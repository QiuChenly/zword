#include "suite.hpp"

uint64_t run_features(FeatureState &state, uint64_t requested) {
    return evaluate_features(&state, requested);
}
