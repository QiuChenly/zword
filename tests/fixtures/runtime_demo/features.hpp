#pragma once
#include <stdint.h>

// Synthetic local UI policy. No license files, secrets or service calls.
struct FeatureState {
    uint64_t status;   // low two bits: Basic, Trial, Team, Studio
    uint64_t timing;   // [grace days:16 | days past expiry:16]
    uint64_t seats;    // [limit:16 | occupied:16]
    volatile uint64_t decision;
};
static_assert(sizeof(FeatureState) == 32);

enum Status : uint64_t { Offline=4, Revoked=8, ReadOnly=16 };
enum Feature : uint64_t { View=1, Edit=2, Export=4, Sync=8, Batch=16 };
enum Reason : uint64_t {
    InGrace=0x100, Expired=0x200, NoSeats=0x400, Disabled=0x800,
    NoNetwork=0x1000, NoDependency=0x2000, Restricted=0x4000, UnknownRequest=0x8000
};
extern "C" uint64_t evaluate_features(FeatureState *state, uint64_t requested);
uint64_t run_features(FeatureState &state, uint64_t requested);
