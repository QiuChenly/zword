#import <Foundation/Foundation.h>

typedef float Channels __attribute__((ext_vector_type(3)));
typedef struct {
    int64_t version;
    void *info;
    void (*retain)(void *);
    void (*release)(void *);
    const char *(*description)(void *);
} Entry;

@interface StoragePacket : NSObject {
@public
    Entry header;
    void (*notify)(int);
    Channels _channels;
}
@property(nonatomic, readonly) Channels channels;
@end
@implementation StoragePacket
- (Channels)channels { return _channels; }
@end
