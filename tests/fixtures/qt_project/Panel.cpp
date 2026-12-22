#include "Panel.hpp"
#include <algorithm>

namespace Gallery {
int Panel::bounded(int input) const { return std::clamp(input, 0, 100); }
void Panel::setLevel(int input) {
    int value = bounded(input);
    if (value != current) {
        current = value;
        emit levelChanged(value);
    }
}
void Panel::setTitle(const QString &text) {
    if (caption != text) {
        caption = text;
        emit titleChanged(text);
    }
}
void Panel::toggle(Mode next) { mode = next; }
int Inspector::scale(int value, int factor) {
    return bounded(value) * std::clamp(factor, 1, 5);
}
void Inspector::select(int row) {
    selected = row >= 0;
    emit activeChanged(selected);
}
void Inspector::select(const QString &name) { select(name.isEmpty() ? -1 : 0); }
}

extern "C" __attribute__((visibility("default"))) QObject *galleryFixture() {
    return new Gallery::Inspector;
}
