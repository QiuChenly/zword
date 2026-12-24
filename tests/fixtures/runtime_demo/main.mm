#import <Foundation/Foundation.h>
#include "suite.hpp"
#include <charconv>
#include <cstdio>
#include <cstring>
#include <inttypes.h>

@interface ScenarioBatch : NSObject
- (void)run:(NSArray<NSNumber *> *)statuses;
@end
@implementation ScenarioBatch
- (void)run:(NSArray<NSNumber *> *)statuses {
    FeatureSuite suite([](FeatureState &state, uint64_t request) { return run_features(state, request); });
    for (NSNumber *status in statuses) {
        for (uint64_t request : {31, 24, 7, 1}) {
            suite.add({{status.unsignedLongLongValue, 3u << 16, (5u << 16) | 4, 0},request});
        }
    }
    auto totals=suite.counts();
    std::printf("{\"counts\":[%u,%u,%u,%u,%u]}\n",totals[0],totals[1],totals[2],totals[3],totals[4]);
}
@end

static bool number(const char *s, uint64_t &value) {
    const char *end=s+std::strlen(s);
    auto parsed=std::from_chars(s,end,value);
    return parsed.ec == std::errc{} && parsed.ptr == end;
}
int show_flags_window();
int main(int argc, char **argv) {
    if (argc==1) return show_flags_window();
    if (argc==2 && !std::strcmp(argv[1],"--batch")) {
        @autoreleasepool { [[ScenarioBatch new] run:@[@0,@1,@2,@3,@6,@7,@11,@19]]; }
        return 0;
    }
    FeatureState state{};
    uint64_t requested;
    if (argc!=5 || !number(argv[1],state.status) || !number(argv[2],state.timing) ||
        !number(argv[3],state.seats) || !number(argv[4],requested)) return 2;
    const auto result=run_features(state,requested);
    std::printf("{\"result\":%" PRIu64 ",\"decision\":%" PRIu64 "}\n",result,state.decision);
    return 0;
}
