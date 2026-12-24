#import <AppKit/AppKit.h>
#include "suite.hpp"
#include <inttypes.h>

@interface FlagWindow : NSObject <NSApplicationDelegate>
@property(strong) NSWindow *window;
@property(strong) NSPopUpButton *plans;
@property(strong) NSArray<NSButton *> *options;
@property(strong) NSArray<NSButton *> *requests;
@property(strong) NSArray<NSTextField *> *results;
@property(strong) NSArray<NSStepper *> *values;
@property(strong) NSArray<NSTextField *> *labels;
@property(strong) NSTextField *decision;
@property(strong) NSTextField *reason;
@end

static NSTextField *label(NSString *s,CGFloat size,BOOL bold=NO) {
    NSTextField *text=[NSTextField labelWithString:s];
    text.font=[NSFont systemFontOfSize:size weight:bold ? NSFontWeightSemibold : NSFontWeightRegular];
    if (!bold) text.textColor=NSColor.secondaryLabelColor;
    return text;
}
@implementation FlagWindow
- (void)applicationDidFinishLaunching:(NSNotification *)note {
    (void)note;
    self.window=[[NSWindow alloc] initWithContentRect:NSMakeRect(0,0,620,486)
        styleMask:NSWindowStyleMaskTitled|NSWindowStyleMaskClosable|NSWindowStyleMaskMiniaturizable
        backing:NSBackingStoreBuffered defer:NO];
    self.window.title=@"功能策略样例";
    self.window.releasedWhenClosed=NO;
    NSView *content=self.window.contentView;
    auto add=^(NSView *v,CGFloat x,CGFloat y,CGFloat w,CGFloat h) {
        v.frame=NSMakeRect(x,y,w,h); [content addSubview:v];
    };
    add(label(@"功能授权测试",23,YES),26,429,290,34);
    add(label(@"本地模拟数据  ·  不连接授权服务",12),366,434,230,20);
    self.plans=[[NSPopUpButton alloc] initWithFrame:NSZeroRect pullsDown:NO];
    [self.plans addItemsWithTitles:@[@"基础版",@"试用版",@"团队版",@"工作室版"]];
    [self.plans selectItemAtIndex:2]; self.plans.target=self; self.plans.action=@selector(refresh:);
    add(self.plans,24,374,155,30);
    NSMutableArray *opts=[NSMutableArray array];
    for (NSString *title in @[@"离线",@"已撤销",@"只读"]) {
        NSButton *b=[NSButton checkboxWithTitle:title target:self action:@selector(refresh:)];
        b.state=opts.count==0 ? NSControlStateValueOn : NSControlStateValueOff;
        add(b,224+opts.count*125,376,105,26); [opts addObject:b];
    }
    self.options=opts;
    NSMutableArray *numbers=[NSMutableArray array], *labels=[NSMutableArray array];
    NSArray *defaults=@[@2,@3,@4,@5];
    for (NSString *s in @[@"过期天数",@"宽限天数",@"已用席位",@"席位上限"]) {
        const CGFloat x=26+numbers.count*145;
        add(label(s,12),x,331,120,20);
        NSTextField *n=label(@"",19,YES); add(n,x,293,68,30); [labels addObject:n];
        NSStepper *stepper=[[NSStepper alloc] init];stepper.minValue=0;stepper.maxValue=65535;
        stepper.integerValue=[defaults[numbers.count] integerValue];stepper.valueWraps=NO;
        stepper.target=self;stepper.action=@selector(refresh:);add(stepper,x+78,293,20,28);[numbers addObject:stepper];
    }
    self.labels=labels; self.values=numbers;
    NSBox *line=[NSBox new];line.boxType=NSBoxSeparator;add(line,26,270,568,1);
    add(label(@"请求功能",13,YES),26,227,170,24);
    NSMutableArray *req=[NSMutableArray array], *res=[NSMutableArray array];
    for (NSString *name in @[@"查看",@"编辑",@"导出",@"同步",@"批处理"]) {
        const CGFloat x=26+req.count*116;
        NSButton *b=[NSButton checkboxWithTitle:name target:self action:@selector(refresh:)];
        b.state=NSControlStateValueOn;add(b,x,191,102,26);[req addObject:b];
        NSTextField *r=label(@"",13,YES);add(r,x+15,158,90,24);[res addObject:r];
    }
    self.requests=req;self.results=res;
    self.decision=label(@"",20,YES);add(self.decision,26,94,566,32);
    self.reason=label(@"",13);self.reason.maximumNumberOfLines=2;self.reason.lineBreakMode=NSLineBreakByWordWrapping;
    add(self.reason,26,30,566,52);
    [self refresh:nil];[self.window center];[self.window makeKeyAndOrderFront:nil];[NSApp activateIgnoringOtherApps:YES];
}
- (void)refresh:(id)sender {
    (void)sender;
    uint64_t status=self.plans.indexOfSelectedItem,request=0;
    for (NSUInteger i=0;i<3;++i) if(self.options[i].state==NSControlStateValueOn) status |= 4ull<<i;
    for (NSUInteger i=0;i<5;++i) if(self.requests[i].state==NSControlStateValueOn) request |= 1ull<<i;
    uint64_t n[4];
    for (NSUInteger i=0;i<4;++i) {
        n[i]=self.values[i].integerValue;
        self.labels[i].stringValue=[NSString stringWithFormat:@"%" PRIu64,n[i]];
    }
    FeatureState s{status,n[0]|(n[1]<<16),n[2]|(n[3]<<16),0};
    auto verdict=run_features(s,request);
    for (NSUInteger i=0;i<5;++i) {
        BOOL active=(verdict & (1ull<<i))!=0;
        self.results[i].stringValue=active?@"已启用":(request & (1ull<<i))?@"未启用":@"未请求";
        self.results[i].textColor=active?NSColor.systemGreenColor:NSColor.secondaryLabelColor;
    }
    self.decision.stringValue=[NSString stringWithFormat:@"功能 0x%02" PRIx64 "      原因 0x%04" PRIx64,verdict&31,verdict&~uint64_t(31)];
    NSMutableArray *reasons=[NSMutableArray array];
    NSArray *names=@[@"离线宽限期",@"已过期",@"席位超限",@"已撤销",@"离线",@"缺少依赖功能",@"只读策略",@"未知请求"];
    for (NSUInteger i=0;i<names.count;++i) if(verdict & (256ull<<i)) [reasons addObject:names[i]];
    self.reason.stringValue=reasons.count?[reasons componentsJoinedByString:@"  ·  "]:@"按套餐和请求功能决定，未触发额外限制。";
}
- (BOOL)applicationShouldTerminateAfterLastWindowClosed:(NSApplication *)app { (void)app; return YES; }
@end
int show_flags_window() {
    @autoreleasepool {
        NSApplication *app=NSApplication.sharedApplication;
        [app setActivationPolicy:NSApplicationActivationPolicyRegular];
        __attribute__((objc_precise_lifetime)) FlagWindow *controller=[FlagWindow new];app.delegate=controller;
        NSMenu *menu=[NSMenu new];NSMenuItem *item=[menu addItemWithTitle:@"功能策略样例" action:NULL keyEquivalent:@""];
        item.submenu=[NSMenu new];[item.submenu addItemWithTitle:@"退出功能策略样例" action:@selector(terminate:) keyEquivalent:@"q"];
        app.mainMenu=menu;[app run];
    }
    return 0;
}
