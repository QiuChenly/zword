#include "features.hpp"

// A deterministic state machine for the mock feature palette. Store intermediate
// decisions as well so a recording can distinguish rejected and revoked requests.
extern "C" __attribute__((noinline)) uint64_t evaluate_features(FeatureState *s, uint64_t requested) {
    const auto status = s->status;
    const auto tier = status & 3;
    uint64_t features = View;
    if (tier != 0) features |= Edit | Export;
    if (tier >= 2) features |= Sync;
    if (tier == 3) features |= Batch;
    features &= requested;
    s->decision = features;
    if (status & Revoked) {
        s->decision = Disabled;
        return Disabled;
    }
    uint64_t reason = 0;
    if (requested & ~uint64_t(31)) reason |= UnknownRequest;
    const auto late = s->timing & 65535;
    const auto grace = (s->timing >> 16) & 65535;
    if (late != 0) {
        if (tier >= 2 && (status & Offline) && late <= grace) {
            reason |= InGrace;
            features &= View | Edit;
        } else {
            features &= View;
            reason |= Expired;
        }
    }
    s->decision = features | reason;
    if (status & Offline) {
        features &= ~Sync;
        reason |= NoNetwork;
    }
    if ((s->seats & 65535) > ((s->seats >> 16) & 65535)) {
        features &= View;
        reason |= NoSeats;
    }
    if (status & ReadOnly) {
        features &= View;
        reason |= Restricted;
    }
    s->decision = features | reason;
    if (!(features & Edit) && (features & (Sync | Batch))) {
        features &= ~(Sync | Batch);
        reason |= NoDependency;
    }
    if (!(features & Export) && (features & Batch)) {
        features &= ~Batch;
        reason |= NoDependency;
    }
    s->decision = features | reason;
    return features | reason;
}
