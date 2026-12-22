// Two unrelated interfaces use slot zero. Only the secondary address point
// takes a Storage receiver, even though both implementations read values.
#include <cstdint>
#include <cstdio>
#include <cstring>
#include <vector>

using Word = std::uint64_t;
struct Count { virtual Word count() const = 0; };
struct Storage { virtual Word capacity() const = 0; };
struct Series final : Count, Storage {
    std::vector<int> values;
    Word count() const override { return values.size(); }
    Word capacity() const override { return values.capacity(); }
};

#ifndef VECTOR_ORACLE
__attribute__((noinline)) Word inspect(const Count &a, const Storage &b) {
    return a.count() + b.capacity();
}

int main(int argc, char **) {
    Series s;
    s.values.reserve(static_cast<Word>(argc) + 2);
    s.values.resize(argc);
    return static_cast<int>(inspect(s, s));
}
#else
// Only the host oracle links the three independent C exports. Copy object
// representations so each export can use its own inferred receiver struct.
extern "C" Word replay_count(const void *);
extern "C" Word replay_capacity(const void *);
extern "C" Word replay_secondary(const void *);

int main() {
    Series s;
    auto offset = [&](const void *p) {
        return reinterpret_cast<uintptr_t>(p) - reinterpret_cast<uintptr_t>(&s);
    };
    const auto secondary = offset(static_cast<const Storage *>(&s));
    if (sizeof(s) != OBJECT_SIZE || offset(static_cast<const Count *>(&s)) != 0 ||
        secondary != SECONDARY_OFFSET || offset(&s.values) != VECTOR_OFFSET) return 1;
    unsigned char bytes[sizeof(s)];
    unsigned cases = 0, distinct = 0, matches[3]{};
    for (unsigned reserve : {0, 1, 2, 7, 16, 127, 256, 1025}) {
        std::vector<int>().swap(s.values);
        s.values.reserve(reserve);
        for (unsigned n = 0; n <= 257; ++n) {
            s.values.resize(n);
            std::memcpy(bytes, static_cast<const void *>(&s), sizeof(s));
            ++cases;
            distinct += s.count() != s.capacity();
            matches[0] += replay_count(bytes) == s.count();
            matches[1] += replay_capacity(bytes) == s.capacity();
            matches[2] += replay_secondary(bytes + secondary) == s.capacity();
        }
    }
    std::printf("%u %u %u %u %u\n", cases, distinct, matches[0], matches[1], matches[2]);
}
#endif
