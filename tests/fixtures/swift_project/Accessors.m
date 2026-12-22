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
