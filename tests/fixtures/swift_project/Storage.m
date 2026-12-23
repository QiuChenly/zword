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
#ifdef STORAGE_ACCESS
@property(nonatomic, assign, getter=readNotify, setter=writeNotify:) void (*notification)(int);
- (void (*)(void *))readRetain;
- (void)writeRetain:(void (*)(void *))callback;
#endif
@end
@implementation StoragePacket
- (Channels)channels { return _channels; }
#ifdef STORAGE_ACCESS
@synthesize notification = notify;
- (void (*)(void *))readRetain { return header.retain; }
- (void)writeRetain:(void (*)(void *))callback { header.retain = callback; }
#endif
@end
