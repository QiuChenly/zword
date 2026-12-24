#pragma once
#include "features.hpp"
#include <array>
#include <vector>

struct Scenario { FeatureState state; uint64_t requested; };

template <class Policy>
class FeatureSuite {
    std::vector<Scenario> rows;
    Policy policy;
public:
    explicit FeatureSuite(Policy p):policy(p) {}
    void add(Scenario scenario) { rows.push_back(scenario); }
    std::array<unsigned,5> counts() {
        std::array<unsigned,5> tally{};
        for (auto &r:rows) {
            auto verdict = policy(r.state,r.requested);
            for (unsigned bit=0; bit<tally.size(); ++bit)
                tally[bit] += (verdict >> bit) & 1;
        }
        return tally;
    }
};
