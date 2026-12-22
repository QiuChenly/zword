#import "Badge.h"
@implementation TBBadge
- (NSString *)formattedTitle {
    return [NSString stringWithFormat:@"[%@]", self.title];
}
@end
@implementation TBBadge (Metrics)
- (NSInteger)widthForScale:(NSInteger)scale { return self.title.length * scale; }
@end
