// Host oracle for the local Panel fixture. Only the native objects enter Qt.
#include "Panel.hpp"
#include <array>
#include <cstdint>
#include <iostream>

namespace Gallery {
struct FixtureLayout {
    static size_t current(Panel &p) {
        return reinterpret_cast<uintptr_t>(&p.current) - reinterpret_cast<uintptr_t>(&p);
    }
    static size_t selected(Inspector &p) {
        return reinterpret_cast<uintptr_t>(&p.selected) - reinterpret_cast<uintptr_t>(&p);
    }
};
}

struct Event {
    unsigned count = 0;
    uint32_t payload = 0;
    uint32_t state = 0;
    void record(uint32_t value, uint32_t atCall) {
        ++count;
        payload = value;
        state = atCall;
    }
    bool operator==(const Event &other) const {
        return count == other.count && payload == other.payload && state == other.state;
    }
};

namespace Inferred {
// The generated include declares the four checked functions, their original
// bodies and the receiver indices extracted from the load/store instructions.
namespace Gallery::Panel { uint64_t levelChanged(uint32_t *, uint32_t); }
namespace Gallery::Inspector { uint64_t activeChanged(uint8_t *, uint32_t); }
#include "checked.inc"

Event level, active;
uint64_t Gallery::Panel::levelChanged(uint32_t *self, uint32_t value) {
    level.record(value, self[levelIndex]);
    return 0;
}
uint64_t Gallery::Inspector::activeChanged(uint8_t *self, uint32_t value) {
    active.record(value, self[activeIndex]);
    return 0;
}
}

int main() {
    Gallery::Inspector native;
    Event level, active;
    QObject::connect(&native, &Gallery::Panel::levelChanged, [&](int value) {
        level.record(value, native.level());
    });
    QObject::connect(&native, &Gallery::Inspector::activeChanged, [&](bool value) {
        active.record(value, native.active());
    });
    // Validate both indices before any recovered code runs. Never pass a real
    // QObject or its private data to an inferred method.
    using Inferred::levelIndex;
    using Inferred::activeIndex;
    std::array<uint32_t, sizeof(Gallery::Panel) / sizeof(uint32_t)> levels;
    std::array<uint8_t, sizeof(Gallery::Inspector)> flags;
    if (levelIndex >= levels.size() || activeIndex >= flags.size() ||
        levelIndex * sizeof(uint32_t) != Gallery::FixtureLayout::current(native) ||
        activeIndex != Gallery::FixtureLayout::selected(native)) {
        std::cerr << "Recovered slot offsets disagree with the host layout\n";
        return 2;
    }
    levels.fill(0xa5a5a5a5);
    flags.fill(0xa5);
    levels[levelIndex] = native.level();
    flags[activeIndex] = native.active();
    auto expectedLevels = levels;
    auto expectedFlags = flags;
    int a, b;
    while (std::cin >> a >> b) {
        level = active = Inferred::level = Inferred::active = {};
        int scaled = native.scale(a, b);
        int bounded = native.bounded(a);
        bool scaleOk = scaled >= 0 && uint64_t(scaled) == Inferred::Gallery::Inspector::scale(0, a, b);
        bool boundOk = bounded >= 0 && uint64_t(bounded) == Inferred::Gallery::Panel::bounded(0, a);

        native.setLevel(a);
        Inferred::Gallery::Panel::setLevel(levels.data(), a);
        expectedLevels[levelIndex] = native.level();
        bool levelOk = levels == expectedLevels && level == Inferred::level;

        native.select(b);
        Inferred::Gallery::Inspector::select(flags.data(), b);
        expectedFlags[activeIndex] = native.active();
        bool activeOk = flags == expectedFlags && active == Inferred::active;
        std::cout << scaleOk << ' ' << boundOk << ' ' << levelOk << ' ' << activeOk << ' '
                  << scaled << ' ' << bounded << ' ' << native.level() << ' '
                  << level.count << ' ' << level.payload << ' ' << level.state << ' '
                  << native.active() << ' ' << active.count << ' ' << active.payload << ' '
                  << active.state << '\n';
    }
}
