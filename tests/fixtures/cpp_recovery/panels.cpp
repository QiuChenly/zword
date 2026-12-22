// Integer-only UI computations with defined wrapping at the boundaries.
// No externally supplied code, application binaries or debug records are used.
#include <algorithm>
#include <array>
#include <cstdint>
#include <cstdio>
#include <cstdlib>

using Word = std::uint64_t;
using Data = std::array<Word, 4>;

namespace panels {
// The source oracle selects methods through this interface. No symbol name is
// needed to call a method in the stripped image. Slots are in source order.
struct Panel {
    virtual Word project(Word, Word) = 0;
    virtual Word select(Word, Word) = 0;
    virtual Word update(Word, Word) = 0;
    virtual Word summary(Word, Word) = 0;
};

#define METHOD __attribute__((noinline)) Word

struct Viewport final : Panel {
    Word left, top, width, height;
    explicit Viewport(Data d) : left(d[0]), top(d[1]), width(d[2]), height(d[3]) {}
    METHOD project(Word x, Word y) override {
        return (y - top) * width + x - left;
    }
    METHOD select(Word x, Word y) override {
        return (x - left < width) && (y - top < height);
    }
    METHOD update(Word dx, Word dy) override {
        left += dx;
        top += dy;
        return left + top;
    }
    METHOD summary(Word pad, Word gap) override {
        return (width + pad) * (height + gap);
    }
};

struct Gauge final : Panel {
    Word minimum, maximum, value, previous;
    explicit Gauge(Data d) : minimum(d[0]), maximum(d[1]), value(d[2]), previous(d[3]) {}
    METHOD project(Word position, Word scale) override {
        return std::max(minimum, std::min(maximum, position * scale));
    }
    METHOD select(Word a, Word b) override {
        return value < previous ? a : b;
    }
    METHOD update(Word step, Word limit) override {
        previous = value;
        value = std::min(limit, value + step);
        return value;
    }
    METHOD summary(Word numerator, Word denominator) override {
        return denominator == 0 ? previous : value * numerator / denominator;
    }
};

struct Swatches final : Panel {
    Data colors;
    explicit Swatches(Data d) : colors(d) {}
    METHOD project(Word index, Word mask) override {
        return colors[index % colors.size()] & mask;
    }
    METHOD select(Word index, Word fallback) override {
        return index < colors.size() ? colors[index] : fallback;
    }
    METHOD update(Word index, Word next) override {
        Word &slot = colors[index % colors.size()];
        Word old = slot;
        slot = next;
        return old;
    }
    METHOD summary(Word index, Word other) override {
        return std::max(colors[index % colors.size()], colors[other % colors.size()]);
    }
};

#undef METHOD

__attribute__((noinline)) Word dispatch(Panel &p, Word slot, Word x, Word y) {
    switch (slot) {
    case 0: return p.project(x, y);
    case 1: return p.select(x, y);
    case 2: return p.update(x, y);
    case 3: return p.summary(x, y);
    default: std::abort();
    }
}
} // namespace panels

using namespace panels;

// Layout is measured in the native reference program. The binary under
// analysis omits this branch entirely (including offset constants).
#ifdef LAYOUT_ORACLE
template<class T>
void layout(T &instance, std::array<const Word *, 4> fields) {
    std::printf("%zu", sizeof(T));
    for (auto field : fields) {
        auto offset = reinterpret_cast<uintptr_t>(field) - reinterpret_cast<uintptr_t>(&instance);
        std::printf(" %zu %zu", static_cast<size_t>(offset), sizeof(*field));
    }
    std::puts("");
}
#endif

int main(int argc, char **argv) {
    Data d{};
#ifdef LAYOUT_ORACLE
    if (argc == 1) {
        Viewport v(d);
        Gauge g(d);
        Swatches s(d);
        layout(v, {&v.left, &v.top, &v.width, &v.height});
        layout(g, {&g.minimum, &g.maximum, &g.value, &g.previous});
        layout(s, {&s.colors[0], &s.colors[1], &s.colors[2], &s.colors[3]});
        return 0;
    }
#endif
    if (argc != 3) return 1;
    Word owner = std::strtoul(argv[1], nullptr, 10);
    Word slot = std::strtoul(argv[2], nullptr, 10);
    if (owner > 2 || slot > 3) return 2;
    std::array<Word, 6> input;
    while (std::fread(&input, sizeof(input), 1, stdin)) {
        std::copy_n(input.begin(), 4, d.begin());
        Viewport v(d);
        Gauge g(d);
        Swatches s(d);
        Panel *objects[] = {&v, &g, &s};
        auto *obj = objects[owner];
        Word result = dispatch(*obj, slot, input[4], input[5]);
        std::fwrite(&result, sizeof(result), 1, stdout);
        std::fwrite(reinterpret_cast<const char *>(obj) + sizeof(void *), sizeof(d), 1, stdout);
    }
}
