#import <Foundation/Foundation.h>
NS_ASSUME_NONNULL_BEGIN
@protocol TBLabel <NSObject>
- (NSString *)formattedTitle;
@end
@interface TBBadge : NSObject <TBLabel>
@property(nonatomic, copy) NSString *title;
- (NSString *)formattedTitle;
@end
@interface TBBadge (Metrics)
- (NSInteger)widthForScale:(NSInteger)scale;
@end
NS_ASSUME_NONNULL_END
