#import <Foundation/Foundation.h>

// Non-matching names make it impossible to pass by stripping a leading '_'.
@interface Shelf : NSObject {
    NSArray *_contents;
    NSString *_label;
    long long _count;
}
@property(nonatomic, copy, getter=caption, setter=rename:) NSString *title;
@property(nonatomic, readonly) NSArray *items;
@property(nonatomic, readonly) NSArray *reversedItems;
@property(nonatomic) long long quantity;
- (long long)quantityPlusOne;
- (long long)quantityOf:(Shelf *)other;
@end

@implementation Shelf
@synthesize title = _label;
@synthesize quantity = _count;
- (NSArray *)items { return _contents; }
- (NSArray *)reversedItems { return [[_contents reverseObjectEnumerator] allObjects]; }
- (long long)quantityPlusOne { return _count + 1; }
- (long long)quantityOf:(Shelf *)other { return other->_count; }
@end

// Same-width operations in several orders. The last method has a mutation
// before producing its result and must never collapse to a pure expression.
@interface Ledger : NSObject {
    uint64_t _balance;
    uint64_t _fee;
}
#ifdef LEDGER_ORACLE
- (void)resetBalance:(uint64_t)balance fee:(uint64_t)fee;
#endif
- (uint64_t)charge:(uint64_t)amount;
- (uint64_t)available;
- (uint64_t)adjusted:(uint64_t)factor bonus:(uint64_t)bonus;
- (uint64_t)capped:(uint64_t)limit;
- (uint64_t)minimum:(uint64_t)floor;
- (uint64_t)post:(uint64_t)amount;
@end

@implementation Ledger
#ifdef LEDGER_ORACLE
- (void)resetBalance:(uint64_t)balance fee:(uint64_t)fee { _balance = balance; _fee = fee; }
#endif
- (uint64_t)charge:(uint64_t)amount { return _balance - (amount + _fee); }
- (uint64_t)available { return _balance - _fee; }
- (uint64_t)adjusted:(uint64_t)factor bonus:(uint64_t)bonus { return _balance * factor + bonus; }
- (uint64_t)capped:(uint64_t)limit { return _balance < limit ? _balance : limit; }
- (uint64_t)minimum:(uint64_t)floor { return _balance > floor ? _balance : floor; }
- (uint64_t)post:(uint64_t)amount { _balance += amount; return _balance - _fee; }
@end

#ifdef LEDGER_ORACLE
#include <inttypes.h>
#include <stdio.h>
int main(void) {
    @autoreleasepool {
        Ledger *ledger = [Ledger new];
        uint64_t balance, fee, amount, bonus;
        while (scanf("%" SCNu64 " %" SCNu64 " %" SCNu64 " %" SCNu64,
                     &balance, &fee, &amount, &bonus) == 4) {
            [ledger resetBalance:balance fee:fee];
            printf("%" PRIu64 " %" PRIu64 " %" PRIu64 " %" PRIu64 " %" PRIu64 "\n",
                   [ledger available], [ledger charge:amount], [ledger adjusted:amount bonus:bonus],
                   [ledger capped:amount], [ledger minimum:amount]);
        }
    }
}
#endif
