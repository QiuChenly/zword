#import <Foundation/Foundation.h>
#include <stdint.h>

@interface Plan : NSObject {
    uint64_t _fee;
    uint64_t _balance;
}
#ifdef PLAN_ORACLE
- (void)resetFee:(uint64_t)fee balance:(uint64_t)balance;
#endif
- (uint64_t)quote:(uint64_t)amount limit:(uint64_t)limit;
- (uint64_t)change:(uint64_t)amount limit:(uint64_t)limit;
- (uint64_t)post:(uint64_t)amount limit:(uint64_t)limit;
@end

@implementation Plan
#ifdef PLAN_ORACLE
- (void)resetFee:(uint64_t)fee balance:(uint64_t)balance {
    _fee = fee;
    _balance = balance;
}
#endif

- (uint64_t)quote:(uint64_t)amount limit:(uint64_t)limit {
    if (__builtin_expect(amount > limit, 0)) return _fee;
    return _balance + amount;
}

- (uint64_t)change:(uint64_t)amount limit:(uint64_t)limit {
    return amount >= limit ? _balance + amount : _fee - limit;
}

// This branch writes the object. A pure conditional return would lose the store.
- (uint64_t)post:(uint64_t)amount limit:(uint64_t)limit {
    if (__builtin_expect(amount > limit, 0)) {
        _fee += amount;
        return _fee;
    }
    return _balance + amount;
}
@end

#ifdef PLAN_ORACLE
#include <inttypes.h>
#include <stdio.h>

int main(void) {
    @autoreleasepool {
        Plan *plan = [Plan new];
        uint64_t fee, balance, amount, limit;
        while (scanf("%" SCNu64 " %" SCNu64 " %" SCNu64 " %" SCNu64,
                     &fee, &balance, &amount, &limit) == 4) {
            [plan resetFee:fee balance:balance];
            printf("%" PRIu64 " %" PRIu64 "\n",
                   [plan quote:amount limit:limit], [plan change:amount limit:limit]);
        }
    }
    return 0;
}
#endif
