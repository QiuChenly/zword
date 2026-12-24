//! Self-tests for the built-in Objective-C SDK declaration table.

use super::objc_api::{
    Global, Method, all_functions, all_globals, all_methods, all_types, class_method, function,
    getter_property, global, instance_method, is_known_type, method, parse, property,
    property_getter, property_setter, superclass, type_origin,
};

// Headers used by the bootstrap assertions; other rows come from the wider
// AppKit/Foundation tables and are checked only for a placed SDK path.

const OBJC_NSOBJECT: &str = "MacOSX.sdk/usr/include/objc/NSObject.h";
const APPKIT_NSWINDOW: &str =
    "MacOSX.sdk/System/Library/Frameworks/AppKit.framework/Versions/C/Headers/NSWindow.h";
const APPKIT_NSRESPONDER: &str =
    "MacOSX.sdk/System/Library/Frameworks/AppKit.framework/Versions/C/Headers/NSResponder.h";
const APPKIT_NSAPPLICATION: &str =
    "MacOSX.sdk/System/Library/Frameworks/AppKit.framework/Versions/C/Headers/NSApplication.h";
const UIKIT_UIRESPONDER: &str = "MacOSX.sdk/System/iOSSupport/System/Library/Frameworks/UIKit.framework/Versions/A/Headers/UIResponder.h";
const UIKIT_UIAPPLICATION: &str = "MacOSX.sdk/System/iOSSupport/System/Library/Frameworks/UIKit.framework/Versions/A/Headers/UIApplication.h";
const FOUNDATION_NSOBJCRUNTIME: &str =
    "MacOSX.sdk/System/Library/Frameworks/Foundation.framework/Versions/C/Headers/NSObjCRuntime.h";


fn origin(header: &str, line: u32) -> String {
    format!("{header}:{line}")
}

fn assert_origin(actual: &str, header: &str, line: u32) {
    assert_eq!(actual, origin(header, line));
}

#[test]
fn nsapplication_bootstrap_declarations_match_the_sdk_headers() {
    assert_eq!(
        class_method("NSApplication", "sharedApplication"),
        Some(&Method {
            class: "NSApplication",
            class_method: true,
            selector: "sharedApplication",
            returns: "NSApplication *",
            arguments: &[],
            property: Some("sharedApplication"),
            origin: "MacOSX.sdk/System/Library/Frameworks/AppKit.framework/Versions/C/Headers/NSApplication.h:193",
        })
    );

    let delegate = instance_method("NSApplication", "delegate").expect("NSApplication delegate getter");
    assert_eq!(delegate.class, "NSApplication");
    assert!(!delegate.class_method);
    assert_eq!(delegate.selector, "delegate");
    assert_eq!(delegate.returns, "id<NSApplicationDelegate>");
    assert!(delegate.arguments.is_empty());
    assert_eq!(delegate.property, Some("delegate"));
    assert_origin(delegate.origin, APPKIT_NSAPPLICATION, 194);

    assert_eq!(
        instance_method("NSApplication", "setDelegate:"),
        Some(&Method {
            class: "NSApplication",
            class_method: false,
            selector: "setDelegate:",
            returns: "void",
            arguments: &["id<NSApplicationDelegate>"],
            property: Some("delegate"),
            origin: "MacOSX.sdk/System/Library/Frameworks/AppKit.framework/Versions/C/Headers/NSApplication.h:194",
        })
    );

    let run = instance_method("NSApplication", "run").expect("NSApplication run");
    assert_eq!(run.class, "NSApplication");
    assert!(!run.class_method);
    assert_eq!(run.returns, "void");
    assert!(run.arguments.is_empty());
    assert_eq!(run.property, None);
    assert_origin(run.origin, APPKIT_NSAPPLICATION, 257);

    let modal = instance_method("NSApplication", "runModalForWindow:").expect("runModalForWindow:");
    assert_eq!(modal.returns, "NSModalResponse");
    assert_eq!(modal.arguments, &["NSWindow *"]);
    assert_eq!(modal.property, None);
    assert_origin(modal.origin, APPKIT_NSAPPLICATION, 258);

    let activate = instance_method("NSApplication", "activateIgnoringOtherApps:")
        .expect("activateIgnoringOtherApps:");
    assert_eq!(activate.returns, "void");
    assert_eq!(activate.arguments, &["BOOL"]);
    assert_origin(activate.origin, APPKIT_NSAPPLICATION, 217);

    let activate_new = instance_method("NSApplication", "activate").expect("activate");
    assert_eq!(activate_new.returns, "void");
    assert_origin(activate_new.origin, APPKIT_NSAPPLICATION, 231);

    let finish = instance_method("NSApplication", "finishLaunching").expect("finishLaunching");
    assert_eq!(finish.returns, "void");
    assert_origin(finish.origin, APPKIT_NSAPPLICATION, 256);

    let terminate = instance_method("NSApplication", "terminate:").expect("terminate:");
    assert_eq!(terminate.arguments, &["id"]);
    assert_origin(terminate.origin, APPKIT_NSAPPLICATION, 267);

    let main_menu = instance_method("NSApplication", "mainMenu").expect("mainMenu getter");
    assert_eq!(main_menu.returns, "NSMenu *");
    assert_eq!(main_menu.property, Some("mainMenu"));
    assert_origin(main_menu.origin, APPKIT_NSAPPLICATION, 286);

    let set_main_menu = instance_method("NSApplication", "setMainMenu:").expect("setMainMenu:");
    assert_eq!(set_main_menu.returns, "void");
    assert_eq!(set_main_menu.arguments, &["NSMenu *"]);
    assert_eq!(set_main_menu.property, Some("mainMenu"));
    assert_origin(set_main_menu.origin, APPKIT_NSAPPLICATION, 286);

    // Kind and class separation: run is not a class method and sharedApplication
    // is not an instance method.
    assert!(class_method("NSApplication", "run").is_none());
    assert!(instance_method("NSApplication", "sharedApplication").is_none());
}

#[test]
fn nsapplication_inherits_nsobject_lifecycle_methods() {
    let alloc = class_method("NSApplication", "alloc").expect("+[NSApplication alloc]");
    assert_eq!(alloc.class, "NSObject");
    assert!(alloc.class_method);
    assert_eq!(alloc.selector, "alloc");
    assert_eq!(alloc.returns, "instancetype");
    assert!(alloc.arguments.is_empty());
    assert_eq!(alloc.property, None);
    assert_origin(alloc.origin, OBJC_NSOBJECT, 74);

    let alloc_with_zone =
        class_method("NSApplication", "allocWithZone:").expect("+[NSApplication allocWithZone:]");
    assert_eq!(alloc_with_zone.class, "NSObject");
    assert_eq!(alloc_with_zone.returns, "instancetype");
    assert_eq!(alloc_with_zone.arguments, &["struct _NSZone *"]);
    assert_origin(alloc_with_zone.origin, OBJC_NSOBJECT, 73);

    let new = class_method("NSApplication", "new").expect("+[NSApplication new]");
    assert_eq!(new.class, "NSObject");
    assert_eq!(new.returns, "instancetype");
    assert_origin(new.origin, OBJC_NSOBJECT, 72);

    // NSResponder, the direct superclass of NSApplication, declares its own
    // -init (NSResponder.h:23); alloc/new come from NSObject.
    let init = instance_method("NSApplication", "init").expect("-[NSApplication init]");
    assert_eq!(init.class, "NSResponder");
    assert!(!init.class_method);
    assert_eq!(init.returns, "instancetype");
    assert!(init.arguments.is_empty());
    assert_origin(init.origin, APPKIT_NSRESPONDER, 23);
    let ui_init = instance_method("UIApplication", "init").expect("-[UIApplication init]");
    assert_eq!(ui_init.class, "NSObject");
    assert_origin(ui_init.origin, OBJC_NSOBJECT, 66);

    let retain = instance_method("NSApplication", "retain").expect("-[NSApplication retain]");
    assert_eq!(retain.class, "NSObject");
    assert_eq!(retain.returns, "instancetype");
    assert_origin(retain.origin, OBJC_NSOBJECT, 36);

    let release = instance_method("NSApplication", "release").expect("-[NSApplication release]");
    assert_eq!(release.returns, "void");
    assert_origin(release.origin, OBJC_NSOBJECT, 37);

    let autorelease =
        instance_method("NSApplication", "autorelease").expect("-[NSApplication autorelease]");
    assert_eq!(autorelease.returns, "instancetype");
    assert_origin(autorelease.origin, OBJC_NSOBJECT, 38);

    let dealloc = instance_method("NSApplication", "dealloc").expect("-[NSApplication dealloc]");
    assert_eq!(dealloc.returns, "void");
    assert_origin(dealloc.origin, OBJC_NSOBJECT, 75);

    // Class and instance variants do not leak into each other.
    assert!(instance_method("NSObject", "alloc").is_none());
    assert!(class_method("NSObject", "init").is_none());
    assert!(class_method("NSObject", "retain").is_none());
}

#[test]
fn uiapplication_bootstrap_declarations_match_the_sdk_headers() {
    assert_eq!(
        class_method("UIApplication", "sharedApplication"),
        Some(&Method {
            class: "UIApplication",
            class_method: true,
            selector: "sharedApplication",
            returns: "UIApplication *",
            arguments: &[],
            property: Some("sharedApplication"),
            origin: "MacOSX.sdk/System/iOSSupport/System/Library/Frameworks/UIKit.framework/Versions/A/Headers/UIApplication.h:87",
        })
    );

    let delegate = instance_method("UIApplication", "delegate").expect("UIApplication delegate");
    assert_eq!(delegate.class, "UIApplication");
    assert_eq!(delegate.returns, "id<UIApplicationDelegate>");
    assert_eq!(delegate.property, Some("delegate"));
    assert_origin(delegate.origin, UIKIT_UIAPPLICATION, 89);

    let set_delegate =
        instance_method("UIApplication", "setDelegate:").expect("UIApplication setDelegate:");
    assert_eq!(set_delegate.returns, "void");
    assert_eq!(set_delegate.arguments, &["id<UIApplicationDelegate>"]);
    assert_eq!(set_delegate.property, Some("delegate"));
    assert_origin(set_delegate.origin, UIKIT_UIAPPLICATION, 89);

    let open_url = instance_method("UIApplication", "openURL:").expect("openURL:");
    assert_eq!(open_url.returns, "BOOL");
    assert_eq!(open_url.arguments, &["NSURL *"]);
    assert_origin(open_url.origin, UIKIT_UIAPPLICATION, 97);

    let can_open = instance_method("UIApplication", "canOpenURL:").expect("canOpenURL:");
    assert_eq!(can_open.returns, "BOOL");
    assert_eq!(can_open.arguments, &["NSURL *"]);
    assert_origin(can_open.origin, UIKIT_UIAPPLICATION, 98);

    let open_url_options =
        instance_method("UIApplication", "openURL:options:completionHandler:")
            .expect("openURL:options:completionHandler:");
    assert_eq!(open_url_options.returns, "void");
    assert_eq!(
        open_url_options.arguments,
        &[
            "NSURL *",
            "NSDictionary<UIApplicationOpenExternalURLOptionsKey, id> *",
            "void (^)(BOOL success)",
        ]
    );
    assert_eq!(open_url_options.property, None);
    assert_origin(open_url_options.origin, UIKIT_UIAPPLICATION, 104);

    let send_event = instance_method("UIApplication", "sendEvent:").expect("sendEvent:");
    assert_eq!(send_event.arguments, &["UIEvent *"]);
    assert_origin(send_event.origin, UIKIT_UIAPPLICATION, 106);

    let key_window = instance_method("UIApplication", "keyWindow").expect("keyWindow");
    assert_eq!(key_window.returns, "UIWindow *");
    assert_eq!(key_window.property, Some("keyWindow"));
    assert_origin(key_window.origin, UIKIT_UIAPPLICATION, 108);

    // -applicationDidFinishLaunching: is a UIApplicationDelegate method, not a
    // UIApplication method.
    assert!(instance_method("UIApplication", "applicationDidFinishLaunching:").is_none());
    let did_finish = instance_method("UIApplicationDelegate", "applicationDidFinishLaunching:")
        .expect("UIApplicationDelegate applicationDidFinishLaunching:");
    assert_eq!(did_finish.class, "UIApplicationDelegate");
    assert_eq!(did_finish.returns, "void");
    assert_eq!(did_finish.arguments, &["UIApplication *"]);
    assert_origin(did_finish.origin, UIKIT_UIAPPLICATION, 359);

    // UIApplication has no -run; its launch entry point is the C function
    // UIApplicationMain.
    assert!(instance_method("UIApplication", "run").is_none());
    assert!(class_method("UIApplication", "run").is_none());
}

#[test]
fn uiapplicationdelegate_protocol_declarations() {
    assert_eq!(superclass("UIApplicationDelegate"), Some("NSObject"));
    assert_origin(
        type_origin("UIApplicationDelegate").expect("UIApplicationDelegate origin"),
        UIKIT_UIAPPLICATION,
        355,
    );

    let will_finish =
        instance_method("UIApplicationDelegate", "application:willFinishLaunchingWithOptions:")
            .expect("willFinishLaunchingWithOptions:");
    assert_eq!(will_finish.returns, "BOOL");
    assert_eq!(
        will_finish.arguments,
        &[
            "UIApplication *",
            "NSDictionary<UIApplicationLaunchOptionsKey, id> *",
        ]
    );
    assert_origin(will_finish.origin, UIKIT_UIAPPLICATION, 360);

    let did_finish_options =
        instance_method("UIApplicationDelegate", "application:didFinishLaunchingWithOptions:")
            .expect("didFinishLaunchingWithOptions:");
    assert_eq!(did_finish_options.returns, "BOOL");
    assert_eq!(
        did_finish_options.arguments,
        &[
            "UIApplication *",
            "NSDictionary<UIApplicationLaunchOptionsKey, id> *",
        ]
    );
    assert_origin(did_finish_options.origin, UIKIT_UIAPPLICATION, 361);

    for (selector, line) in [
        ("applicationDidBecomeActive:", 365),
        ("applicationWillResignActive:", 369),
        ("applicationDidEnterBackground:", 373),
        ("applicationWillEnterForeground:", 377),
        ("applicationDidReceiveMemoryWarning:", 389),
    ] {
        let entry = instance_method("UIApplicationDelegate", selector)
            .unwrap_or_else(|| panic!("missing {selector}"));
        assert_eq!(entry.returns, "void");
        assert_eq!(entry.arguments, &["UIApplication *"]);
        assert_eq!(entry.property, None);
        assert_origin(entry.origin, UIKIT_UIAPPLICATION, line);
    }

    // Protocol lookups inherit NSObject methods.
    let responds =
        instance_method("UIApplicationDelegate", "respondsToSelector:").expect("respondsToSelector:");
    assert_eq!(responds.class, "NSObject");
    assert_eq!(responds.returns, "BOOL");
}

#[test]
fn nsapplicationdelegate_protocol_declarations() {
    assert_eq!(superclass("NSApplicationDelegate"), Some("NSObject"));
    assert_origin(
        type_origin("NSApplicationDelegate").expect("NSApplicationDelegate origin"),
        APPKIT_NSAPPLICATION,
        398,
    );

    let should_terminate = instance_method("NSApplicationDelegate", "applicationShouldTerminate:")
        .expect("applicationShouldTerminate:");
    assert_eq!(should_terminate.returns, "NSApplicationTerminateReply");
    assert_eq!(should_terminate.arguments, &["NSApplication *"]);
    assert_origin(should_terminate.origin, APPKIT_NSAPPLICATION, 407);

    let open_urls = instance_method("NSApplicationDelegate", "application:openURLs:")
        .expect("application:openURLs:");
    assert_eq!(open_urls.returns, "void");
    assert_eq!(
        open_urls.arguments,
        &["NSApplication *", "NSArray<NSURL *> *"]
    );
    assert_origin(open_urls.origin, APPKIT_NSAPPLICATION, 412);

    let open_file = instance_method("NSApplicationDelegate", "application:openFile:")
        .expect("application:openFile:");
    assert_eq!(open_file.returns, "BOOL");
    assert_eq!(open_file.arguments, &["NSApplication *", "NSString *"]);
    assert_origin(open_file.origin, APPKIT_NSAPPLICATION, 414);

    let open_files = instance_method("NSApplicationDelegate", "application:openFiles:")
        .expect("application:openFiles:");
    assert_eq!(open_files.returns, "void");
    assert_eq!(
        open_files.arguments,
        &["NSApplication *", "NSArray<NSString *> *"]
    );
    assert_origin(open_files.origin, APPKIT_NSAPPLICATION, 415);

    let last_window = instance_method(
        "NSApplicationDelegate",
        "applicationShouldTerminateAfterLastWindowClosed:",
    )
    .expect("applicationShouldTerminateAfterLastWindowClosed:");
    assert_eq!(last_window.returns, "BOOL");
    assert_eq!(last_window.arguments, &["NSApplication *"]);
    assert_origin(last_window.origin, APPKIT_NSAPPLICATION, 422);

    let reopen = instance_method(
        "NSApplicationDelegate",
        "applicationShouldHandleReopen:hasVisibleWindows:",
    )
    .expect("applicationShouldHandleReopen:hasVisibleWindows:");
    assert_eq!(reopen.returns, "BOOL");
    assert_eq!(reopen.arguments, &["NSApplication *", "BOOL"]);
    assert_origin(reopen.origin, APPKIT_NSAPPLICATION, 423);

    let dock_menu = instance_method("NSApplicationDelegate", "applicationDockMenu:")
        .expect("applicationDockMenu:");
    assert_eq!(dock_menu.returns, "NSMenu *");
    assert_eq!(dock_menu.arguments, &["NSApplication *"]);
    assert_origin(dock_menu.origin, APPKIT_NSAPPLICATION, 424);

    let restorable = instance_method(
        "NSApplicationDelegate",
        "applicationSupportsSecureRestorableState:",
    )
    .expect("applicationSupportsSecureRestorableState:");
    assert_eq!(restorable.returns, "BOOL");
    assert_eq!(restorable.arguments, &["NSApplication *"]);
    assert_origin(restorable.origin, APPKIT_NSAPPLICATION, 440);

    let will_finish = instance_method("NSApplicationDelegate", "applicationWillFinishLaunching:")
        .expect("applicationWillFinishLaunching:");
    assert_eq!(will_finish.returns, "void");
    assert_eq!(will_finish.arguments, &["NSNotification *"]);
    assert_origin(will_finish.origin, APPKIT_NSAPPLICATION, 512);

    let did_finish = instance_method("NSApplicationDelegate", "applicationDidFinishLaunching:")
        .expect("applicationDidFinishLaunching:");
    assert_eq!(did_finish.returns, "void");
    assert_eq!(did_finish.arguments, &["NSNotification *"]);
    assert_origin(did_finish.origin, APPKIT_NSAPPLICATION, 513);
}

#[test]
fn superclass_walk_returns_the_declaring_class() {
    assert_eq!(superclass("NSObject"), None);
    assert_eq!(superclass("NSResponder"), Some("NSObject"));
    assert_eq!(superclass("NSApplication"), Some("NSResponder"));
    assert_eq!(superclass("UIResponder"), Some("NSObject"));
    assert_eq!(superclass("UIApplication"), Some("UIResponder"));
    assert_eq!(superclass("NSApplicationDelegate"), Some("NSObject"));
    assert_eq!(superclass("UIApplicationDelegate"), Some("NSObject"));
    assert_eq!(superclass("NSWindow"), Some("NSResponder"));
    assert_eq!(superclass("NSTextField"), Some("NSControl"));
    assert_eq!(superclass("NSOpenPanel"), Some("NSSavePanel"));
    assert_eq!(superclass("NSWindowDelegate"), Some("NSObject"));
    assert_eq!(superclass(""), None);

    assert_origin(
        type_origin("NSApplication").expect("NSApplication origin"),
        APPKIT_NSAPPLICATION,
        189,
    );
    assert_origin(
        type_origin("UIApplication").expect("UIApplication origin"),
        UIKIT_UIAPPLICATION,
        85,
    );
    assert_origin(
        type_origin("NSResponder").expect("NSResponder origin"),
        APPKIT_NSRESPONDER,
        21,
    );
    assert_origin(
        type_origin("UIResponder").expect("UIResponder origin"),
        UIKIT_UIRESPONDER,
        82,
    );
    assert_origin(
        type_origin("NSObject").expect("NSObject origin"),
        OBJC_NSOBJECT,
        53,
    );
    assert_eq!(
        type_origin("NSWindow"),
        Some("MacOSX.sdk/System/Library/Frameworks/AppKit.framework/Versions/C/Headers/NSWindow.h:283")
    );

    // The returned row names its declaring class, not the receiver passed in.
    let responder = instance_method("NSApplication", "nextResponder").expect("nextResponder");
    assert_eq!(responder.class, "NSResponder");
    assert_eq!(responder.returns, "NSResponder *");
    assert_eq!(responder.property, Some("nextResponder"));
    assert_origin(responder.origin, APPKIT_NSRESPONDER, 26);

    let ui_responder =
        instance_method("UIApplication", "nextResponder").expect("UIResponder nextResponder");
    assert_eq!(ui_responder.class, "UIResponder");
    assert_eq!(ui_responder.returns, "UIResponder *");
    assert_origin(ui_responder.origin, UIKIT_UIRESPONDER, 84);

    let description =
        instance_method("NSApplication", "description").expect("NSObject description");
    assert_eq!(description.class, "NSObject");
    assert_eq!(description.returns, "NSString *");
    assert_eq!(description.property, Some("description"));
    assert_origin(description.origin, OBJC_NSOBJECT, 43);

    let ui_description =
        instance_method("UIApplication", "description").expect("UIApplication description");
    assert_eq!(ui_description.class, "NSObject");
    assert_eq!(ui_description.property, Some("description"));

    let ui_alloc = class_method("UIApplication", "alloc").expect("+[UIApplication alloc]");
    assert_eq!(ui_alloc.class, "NSObject");
    assert_eq!(ui_alloc.returns, "instancetype");

    let equal = instance_method("NSApplication", "isEqual:").expect("isEqual:");
    assert_eq!(equal.class, "NSObject");
    assert_eq!(equal.returns, "BOOL");
    assert_eq!(equal.arguments, &["id"]);
    assert_origin(equal.origin, OBJC_NSOBJECT, 17);

    // Lookups do not walk downward or into unrelated classes.
    assert!(class_method("NSObject", "sharedApplication").is_none());
    assert!(instance_method("NSObject", "delegate").is_none());
    assert!(instance_method("NSResponder", "run").is_none());
    assert!(instance_method("NSObject", "nextResponder").is_none());
    assert!(instance_method("NSApplication", "applicationDidFinishLaunching:").is_none());
    assert!(instance_method("NSWindow", "makeKeyAndOrderFront:").is_some());
    assert_eq!(class_method("NSWindow", "alloc").expect("+[NSWindow alloc]").class, "NSObject");
    assert_eq!(instance_method("NSView", "init").expect("-[NSView init]").returns, "instancetype");
    assert!(instance_method("", "init").is_none());
}

#[test]
fn responder_hierarchy_declarations() {
    let try_perform =
        instance_method("NSResponder", "tryToPerform:with:").expect("tryToPerform:with:");
    assert_eq!(try_perform.class, "NSResponder");
    assert_eq!(try_perform.returns, "BOOL");
    assert_eq!(try_perform.arguments, &["SEL", "id"]);
    assert_origin(try_perform.origin, APPKIT_NSRESPONDER, 27);

    let key_equivalent =
        instance_method("NSResponder", "performKeyEquivalent:").expect("performKeyEquivalent:");
    assert_eq!(key_equivalent.returns, "BOOL");
    assert_eq!(key_equivalent.arguments, &["NSEvent *"]);
    assert_origin(key_equivalent.origin, APPKIT_NSRESPONDER, 28);

    for (selector, line) in [("mouseDown:", 30), ("keyDown:", 44)] {
        let entry = instance_method("NSResponder", selector).expect(selector);
        assert_eq!(entry.returns, "void");
        assert_eq!(entry.arguments, &["NSEvent *"]);
        assert_origin(entry.origin, APPKIT_NSRESPONDER, line);
    }

    let accepts = instance_method("NSResponder", "acceptsFirstResponder")
        .expect("acceptsFirstResponder");
    assert_eq!(accepts.returns, "BOOL");
    assert_eq!(accepts.property, Some("acceptsFirstResponder"));
    assert_origin(accepts.origin, APPKIT_NSRESPONDER, 104);

    let become_first =
        instance_method("NSResponder", "becomeFirstResponder").expect("becomeFirstResponder");
    assert_eq!(become_first.returns, "BOOL");
    assert_eq!(become_first.property, None);
    assert_origin(become_first.origin, APPKIT_NSRESPONDER, 105);

    let resign = instance_method("NSResponder", "resignFirstResponder").expect("resignFirstResponder");
    assert_eq!(resign.returns, "BOOL");
    assert_origin(resign.origin, APPKIT_NSRESPONDER, 106);

    let interpret = instance_method("NSResponder", "interpretKeyEvents:")
        .expect("interpretKeyEvents:");
    assert_eq!(interpret.arguments, &["NSArray<NSEvent *> *"]);
    assert_origin(interpret.origin, APPKIT_NSRESPONDER, 108);

    let can_become = instance_method("UIResponder", "canBecomeFirstResponder")
        .expect("canBecomeFirstResponder");
    assert_eq!(can_become.class, "UIResponder");
    assert_eq!(can_become.returns, "BOOL");
    assert_eq!(can_become.property, Some("canBecomeFirstResponder"));
    assert_origin(can_become.origin, UIKIT_UIRESPONDER, 86);

    let ui_become =
        instance_method("UIResponder", "becomeFirstResponder").expect("UIResponder becomeFirstResponder");
    assert_eq!(ui_become.returns, "BOOL");
    assert_eq!(ui_become.property, None);
    assert_origin(ui_become.origin, UIKIT_UIRESPONDER, 87);

    let can_resign = instance_method("UIResponder", "canResignFirstResponder")
        .expect("canResignFirstResponder");
    assert_eq!(can_resign.returns, "BOOL");
    assert_eq!(can_resign.property, Some("canResignFirstResponder"));
    assert_origin(can_resign.origin, UIKIT_UIRESPONDER, 89);

    let ui_resign =
        instance_method("UIResponder", "resignFirstResponder").expect("UIResponder resignFirstResponder");
    assert_eq!(ui_resign.returns, "BOOL");
    assert_origin(ui_resign.origin, UIKIT_UIRESPONDER, 90);

    let first = instance_method("UIResponder", "isFirstResponder").expect("isFirstResponder");
    assert_eq!(first.returns, "BOOL");
    assert_eq!(first.property, Some("isFirstResponder"));
    assert_origin(first.origin, UIKIT_UIRESPONDER, 92);

    for (selector, line) in [
        ("touchesBegan:withEvent:", 99),
        ("touchesMoved:withEvent:", 100),
        ("touchesEnded:withEvent:", 101),
        ("touchesCancelled:withEvent:", 102),
    ] {
        let entry = instance_method("UIResponder", selector).expect(selector);
        assert_eq!(entry.returns, "void");
        assert_eq!(entry.arguments, &["NSSet<UITouch *> *", "UIEvent *"]);
        assert_origin(entry.origin, UIKIT_UIRESPONDER, line);
    }
}

#[test]
fn property_lookup_maps_getters_and_setters_to_the_property_name() {
    // NSApplication delegate: readwrite property with both accessors.
    let delegate = property("NSApplication", "delegate").expect("delegate property");
    assert_eq!(delegate.selector, "delegate");
    assert_eq!(delegate.class, "NSApplication");
    assert!(!delegate.class_method);
    assert_eq!(delegate.returns, "id<NSApplicationDelegate>");
    assert_eq!(delegate.property, Some("delegate"));
    assert!(delegate.arguments.is_empty());

    let setter = instance_method("NSApplication", "setDelegate:").expect("setDelegate:");
    assert_eq!(setter.property, Some("delegate"));
    assert_eq!(setter.arguments, &["id<NSApplicationDelegate>"]);

    // Getter names that differ from the property name.
    let active = property("NSApplication", "active").expect("active property");
    assert_eq!(active.selector, "isActive");
    assert_eq!(active.returns, "BOOL");
    assert_eq!(active.property, Some("active"));
    assert_origin(active.origin, APPKIT_NSAPPLICATION, 203);
    assert!(instance_method("NSApplication", "setActive:").is_none());

    let hidden = property("NSApplication", "hidden").expect("hidden property");
    assert_eq!(hidden.selector, "isHidden");
    assert_eq!(hidden.property, Some("hidden"));
    assert_origin(hidden.origin, APPKIT_NSAPPLICATION, 204);

    let running = property("NSApplication", "running").expect("running property");
    assert_eq!(running.selector, "isRunning");
    assert_eq!(running.property, Some("running"));
    assert_origin(running.origin, APPKIT_NSAPPLICATION, 205);

    let main_window = property("NSApplication", "mainWindow").expect("mainWindow property");
    assert_eq!(main_window.selector, "mainWindow");
    assert_eq!(main_window.returns, "NSWindow *");
    assert_eq!(main_window.property, Some("mainWindow"));
    assert_origin(main_window.origin, APPKIT_NSAPPLICATION, 201);

    let key_window = property("NSApplication", "keyWindow").expect("keyWindow property");
    assert_eq!(key_window.selector, "keyWindow");
    assert_eq!(key_window.returns, "NSWindow *");

    let modal_window = property("NSApplication", "modalWindow").expect("modalWindow property");
    assert_eq!(modal_window.selector, "modalWindow");
    assert_eq!(modal_window.returns, "NSWindow *");
    assert_origin(modal_window.origin, APPKIT_NSAPPLICATION, 263);

    let main_menu = property("NSApplication", "mainMenu").expect("mainMenu property");
    assert_eq!(main_menu.selector, "mainMenu");
    assert_eq!(main_menu.returns, "NSMenu *");
    assert_eq!(main_menu.property, Some("mainMenu"));

    // A class property getter.
    let shared = property("NSApplication", "sharedApplication").expect("sharedApplication property");
    assert_eq!(shared.selector, "sharedApplication");
    assert!(shared.class_method);
    assert_eq!(shared.returns, "NSApplication *");
    assert_eq!(shared.property, Some("sharedApplication"));

    // UIApplication properties, including getter= and getter/setter pairs.
    let ui_delegate = property("UIApplication", "delegate").expect("UIApplication delegate");
    assert_eq!(ui_delegate.selector, "delegate");
    assert_eq!(ui_delegate.returns, "id<UIApplicationDelegate>");
    assert_eq!(ui_delegate.property, Some("delegate"));
    let ui_setter = instance_method("UIApplication", "setDelegate:").expect("UIApplication setDelegate:");
    assert_eq!(ui_setter.property, Some("delegate"));
    assert_eq!(ui_setter.arguments, &["id<UIApplicationDelegate>"]);

    let idle = property("UIApplication", "idleTimerDisabled").expect("idleTimerDisabled");
    assert_eq!(idle.selector, "isIdleTimerDisabled");
    assert_eq!(idle.returns, "BOOL");
    assert_eq!(idle.property, Some("idleTimerDisabled"));
    assert_origin(idle.origin, UIKIT_UIAPPLICATION, 95);
    let idle_setter = instance_method("UIApplication", "setIdleTimerDisabled:")
        .expect("setIdleTimerDisabled:");
    assert_eq!(idle_setter.returns, "void");
    assert_eq!(idle_setter.arguments, &["BOOL"]);
    assert_eq!(idle_setter.property, Some("idleTimerDisabled"));
    assert_origin(idle_setter.origin, UIKIT_UIAPPLICATION, 95);

    let ignoring = property("UIApplication", "ignoringInteractionEvents")
        .expect("ignoringInteractionEvents");
    assert_eq!(ignoring.selector, "isIgnoringInteractionEvents");
    assert_eq!(ignoring.returns, "BOOL");
    assert_eq!(ignoring.property, Some("ignoringInteractionEvents"));
    assert_origin(ignoring.origin, UIKIT_UIAPPLICATION, 93);

    let ui_key_window = property("UIApplication", "keyWindow").expect("UIApplication keyWindow");
    assert_eq!(ui_key_window.selector, "keyWindow");
    assert_eq!(ui_key_window.returns, "UIWindow *");

    // `@property(nonatomic, readonly) BOOL isFirstResponder;` has the default
    // accessor names: getter isFirstResponder, property isFirstResponder.
    let first_responder = property("UIResponder", "isFirstResponder").expect("isFirstResponder");
    assert_eq!(first_responder.selector, "isFirstResponder");
    assert_eq!(first_responder.property, Some("isFirstResponder"));

    // Properties inherited from NSObject.
    let description = property("NSApplication", "description").expect("description property");
    assert_eq!(description.class, "NSObject");
    assert_eq!(description.selector, "description");
    assert_eq!(description.returns, "NSString *");
    assert_eq!(description.property, Some("description"));

    let hash = property("UIApplication", "hash").expect("hash property");
    assert_eq!(hash.class, "NSObject");
    assert_eq!(hash.selector, "hash");
    assert_eq!(hash.returns, "NSUInteger");

    let superclass_property = property("UIResponder", "superclass").expect("superclass property");
    assert_eq!(superclass_property.class, "NSObject");
    assert_eq!(superclass_property.selector, "superclass");
    assert_eq!(superclass_property.returns, "Class");
    assert_eq!(superclass_property.property, Some("superclass"));

    // Selector names are not property names.
    assert!(property("NSApplication", "setDelegate:").is_none());
    assert!(property("NSApplication", "isActive").is_none());
    assert!(property("NSApplication", "missing").is_none());
    assert_eq!(property("NSWindow", "delegate").expect("NSWindow delegate").selector, "delegate");
    assert!(property("", "delegate").is_none());
}

#[test]
fn class_and_protocol_declarations_are_known_only_when_declared() {
    for name in [
        "NSObject",
        "NSResponder",
        "NSApplication",
        "NSApplicationDelegate",
        "UIResponder",
        "UIApplication",
        "UIApplicationDelegate",
    ] {
        assert!(is_known_type(name), "{name} should be declared");
    }
    for name in ["NSWindow", "NSView", "NSMenu", "NSPanel", "NSTextField", "UIApplicationDelegate"] {
        assert!(is_known_type(name), "{name} should be declared");
    }
    for name in ["UIView", "UIWindow", "UIDevice", "NSManagedObject", ""] {
        assert!(!is_known_type(name), "{name} is not in the curated table");
    }
}

#[test]
fn startup_and_class_name_c_functions() {
    assert_eq!(
        function("NSApplicationMain"),
        Some(&super::objc_api::Function {
            name: "NSApplicationMain",
            returns: "int",
            arguments: &["int", "const char **"],
            origin: "MacOSX.sdk/System/Library/Frameworks/AppKit.framework/Versions/C/Headers/NSApplication.h:610",
        })
    );

    let ui_main = function("UIApplicationMain").expect("UIApplicationMain");
    assert_eq!(ui_main.returns, "int");
    assert_eq!(
        ui_main.arguments,
        &["int", "char **", "NSString *", "NSString *"]
    );
    assert_origin(ui_main.origin, UIKIT_UIAPPLICATION, 546);

    let from_class = function("NSStringFromClass").expect("NSStringFromClass");
    assert_eq!(from_class.returns, "NSString *");
    assert_eq!(from_class.arguments, &["Class"]);
    assert_origin(from_class.origin, FOUNDATION_NSOBJCRUNTIME, 625);

    let class_from_string = function("NSClassFromString").expect("NSClassFromString");
    assert_eq!(class_from_string.returns, "Class");
    assert_eq!(class_from_string.arguments, &["NSString *"]);
    assert_origin(class_from_string.origin, FOUNDATION_NSOBJCRUNTIME, 626);

    assert!(function("NSApplicationLoad").is_none());
    assert!(function("objc_msgSend").is_none());
    assert!(instance_method("NSApplication", "NSApplicationMain").is_none());
    assert!(instance_method("UIApplication", "UIApplicationMain").is_none());
}

#[test]
fn every_row_is_reachable_and_satisfies_the_table_invariants() {
    let methods = all_methods();
    let functions = all_functions();
    assert!(methods.len() >= 4000, "expected the curated table, got {}", methods.len());
    assert!(functions.len() >= 4);
    assert!(all_types().count() >= 125);

    let mut keys = std::collections::BTreeSet::new();
    let mut seen_appkit_application = false;
    let mut seen_uikit_application = false;
    for entry in methods {
        assert!(!entry.class.is_empty());
        assert!(!entry.selector.is_empty());
        assert!(!entry.returns.is_empty());
        assert!(entry.selector.matches(':').count() == entry.arguments.len(),
            "{} {} selector/argument mismatch", entry.class, entry.selector);
        for argument in entry.arguments {
            assert!(!argument.is_empty());
            assert!(!argument.contains(';'));
        }
        for field in [entry.class, entry.selector, entry.returns, entry.origin] {
            assert!(!field.contains('\t') && !field.contains('\n') && !field.contains('\r'));
        }
        assert!(keys.insert((entry.class, entry.class_method, entry.selector)),
            "duplicate row {} {} {}", if entry.class_method { "+" } else { "-" }, entry.class, entry.selector);
        assert_eq!(method(entry.class, entry.class_method, entry.selector), Some(entry));
        assert!(is_known_type(entry.class));

        let (path, line) = entry.origin.rsplit_once(':').expect("origin has a line");
        assert!(path.starts_with("MacOSX.sdk/") && path.ends_with(".h"), "unexpected header {}", path);
        assert!(line.parse::<u32>().is_ok_and(|number| number > 0));

        if let Some(prop) = entry.property {
            assert!(!prop.is_empty());
            assert!(entry.arguments.len() <= 1, "property row with several arguments");
            let getter = property(entry.class, prop)
                .unwrap_or_else(|| panic!("property {prop} on {} has no getter", entry.class));
            assert_eq!(getter.property, Some(prop));
            assert!(getter.arguments.is_empty());
            // The getter is on the same class or an ancestor of the row's class.
            let mut ancestor = Some(entry.class);
            let mut reached = false;
            while let Some(name) = ancestor {
                if name == getter.class {
                    reached = true;
                    break;
                }
                ancestor = superclass(name);
            }
            assert!(reached, "{prop} getter {} is not on {}'s hierarchy", getter.class, entry.class);
        }

        // Every declared class reaches NSObject through declared superclasses.
        let mut current = Some(entry.class);
        let mut steps = 0;
        let mut root = None;
        while let Some(name) = current {
            steps += 1;
            assert!(steps <= 8, "{} has an unexpectedly deep hierarchy", entry.class);
            match superclass(name) {
                Some(parent) => current = Some(parent),
                None => {
                    root = Some(name);
                    break;
                }
            }
        }
        assert_eq!(root, Some("NSObject"), "{} should descend from NSObject", entry.class);

        if entry.class == "NSApplication" && entry.selector == "run" {
            seen_appkit_application = true;
        }
        if entry.class == "UIApplication" && entry.selector == "setDelegate:" {
            seen_uikit_application = true;
        }
    }
    assert!(seen_appkit_application);
    assert!(seen_uikit_application);

    let mut function_names = std::collections::BTreeSet::new();
    for entry in functions {
        assert!(function_names.insert(entry.name));
        assert_eq!(function(entry.name), Some(entry));
        assert!(!entry.returns.is_empty());
        let (path, line) = entry.origin.rsplit_once(':').expect("origin has a line");
        assert!(path.starts_with("MacOSX.sdk/") && path.ends_with(".h"), "unexpected header {}", path);
        assert!(line.parse::<u32>().is_ok_and(|number| number > 0));
    }

    // The raw data file has exactly the parsed rows: 7 type declarations plus
    // every method and function row.
    let data = include_str!("../../types/objc-api.tsv");
    let mut data_rows = 0;
    let mut type_rows = 0;
    for (index, line) in data.lines().enumerate() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let columns: Vec<&str> = line.split('\t').collect();
        assert_eq!(columns.len(), 7, "data line {}", index + 1);
        data_rows += 1;
        if columns[1] == "@" {
            type_rows += 1;
        }
    }
    assert_eq!(type_rows, all_types().count());
    assert!(type_rows >= 125);
    assert_eq!(
        data_rows,
        type_rows + methods.len() + functions.len() + all_globals().len()
    );

    // Every type declaration has an interface origin in a known header.
    for name in all_types() {
        let origin = type_origin(name).unwrap_or_else(|| panic!("{name} origin"));
        let (path, line) = origin.rsplit_once(':').expect("origin has a line");
        assert!(path.starts_with("MacOSX.sdk/") && path.ends_with(".h"));
        assert!(line.parse::<u32>().is_ok_and(|number| number > 0));
    }
}

#[test]
fn parser_rejects_malformed_tables() {
    let valid = "\
Test\t@\t-\t-\t-\t-\tMacOSX.sdk/usr/include/objc/NSObject.h:53\n\
Test\t-\tsetValue:\tvoid\tid\tvalue\tMacOSX.sdk/usr/include/objc/NSObject.h:10\n\
Test\t-\tvalue\tid\t-\tvalue\tMacOSX.sdk/usr/include/objc/NSObject.h:11\n\
Test\t+\tcreate\tinstancetype\t-\t-\tMacOSX.sdk/usr/include/objc/NSObject.h:12\n";
    if let Err(error) = parse(valid) {
        panic!("valid fixture rejected: {error}");
    }
    // A class method and an instance method may share a selector.
    let shared = "Test\t@\t-\t-\t-\t-\tMacOSX.sdk/usr/include/objc/NSObject.h:1\n\
                  Test\t+\tvalue\tid\t-\t-\tMacOSX.sdk/usr/include/objc/NSObject.h:2\n\
                  Test\t-\tvalue\tid\t-\t-\tMacOSX.sdk/usr/include/objc/NSObject.h:3\n";
    assert!(parse(shared).is_ok());

    let cases: &[(&str, &str)] = &[
        (
            "too few columns",
            "Test\t@\tNSObject\t-\t-\tMacOSX.sdk/usr/include/objc/NSObject.h:53\n",
        ),
        (
            "too many columns",
            "Test\t@\tNSObject\t-\t-\t-\tMacOSX.sdk/usr/include/objc/NSObject.h:53\textra\n",
        ),
        (
            "bad origin prefix",
            "Test\t@\tNSObject\t-\t-\t-\tusr/include/objc/NSObject.h:53\n",
        ),
        (
            "origin without line",
            "Test\t@\tNSObject\t-\t-\t-\tMacOSX.sdk/usr/include/objc/NSObject.h\n",
        ),
        (
            "origin line zero",
            "Test\t@\tNSObject\t-\t-\t-\tMacOSX.sdk/usr/include/objc/NSObject.h:0\n",
        ),
        (
            "origin line not numeric",
            "Test\t@\tNSObject\t-\t-\t-\tMacOSX.sdk/usr/include/objc/NSObject.h:x\n",
        ),
        (
            "unknown kind",
            "Test\t*\tfoo\tvoid\t-\t-\tMacOSX.sdk/usr/include/objc/NSObject.h:1\n",
        ),
        (
            "bad class name",
            "Test-With-Dash\t@\t-\t-\t-\t-\tMacOSX.sdk/usr/include/objc/NSObject.h:1\n",
        ),
        (
            "superclass row with return type",
            "Test\t@\tNSObject\tvoid\t-\t-\tMacOSX.sdk/usr/include/objc/NSObject.h:1\n",
        ),
        (
            "unknown superclass",
            "Child\t@\tMissing\t-\t-\t-\tMacOSX.sdk/usr/include/objc/NSObject.h:1\n",
        ),
        (
            "duplicate type",
            "Test\t@\tNSObject\t-\t-\t-\tMacOSX.sdk/usr/include/objc/NSObject.h:1\n\
             Test\t@\t-\t-\t-\t-\tMacOSX.sdk/usr/include/objc/NSObject.h:2\n",
        ),
        (
            "superclass cycle",
            "A\t@\tB\t-\t-\t-\tMacOSX.sdk/usr/include/objc/NSObject.h:1\n\
             B\t@\tA\t-\t-\t-\tMacOSX.sdk/usr/include/objc/NSObject.h:2\n",
        ),
        (
            "method without type",
            "Ghost\t-\tinit\tinstancetype\t-\t-\tMacOSX.sdk/usr/include/objc/NSObject.h:1\n",
        ),
        (
            "duplicate method",
            "Test\t@\t-\t-\t-\t-\tMacOSX.sdk/usr/include/objc/NSObject.h:1\n\
             Test\t-\tinit\tinstancetype\t-\t-\tMacOSX.sdk/usr/include/objc/NSObject.h:2\n\
             Test\t-\tinit\tinstancetype\t-\t-\tMacOSX.sdk/usr/include/objc/NSObject.h:3\n",
        ),
        (
            "selector and argument mismatch",
            "Test\t@\t-\t-\t-\t-\tMacOSX.sdk/usr/include/objc/NSObject.h:1\n\
             Test\t-\tsetValue:\tvoid\t-\t-\tMacOSX.sdk/usr/include/objc/NSObject.h:2\n",
        ),
        (
            "malformed selector",
            "Test\t@\t-\t-\t-\t-\tMacOSX.sdk/usr/include/objc/NSObject.h:1\n\
             Test\t-\tset::value:\tvoid\tid\t-\tMacOSX.sdk/usr/include/objc/NSObject.h:2\n",
        ),
        (
            "empty selector",
            "Test\t@\t-\t-\t-\t-\tMacOSX.sdk/usr/include/objc/NSObject.h:1\n\
             Test\t-\t\tvoid\t-\t-\tMacOSX.sdk/usr/include/objc/NSObject.h:2\n",
        ),
        (
            "empty arguments column",
            "Test\t@\t-\t-\t-\t-\tMacOSX.sdk/usr/include/objc/NSObject.h:1\n\
             Test\t-\tinit\tinstancetype\t\t-\tMacOSX.sdk/usr/include/objc/NSObject.h:2\n",
        ),
        (
            "empty argument type",
            "Test\t@\t-\t-\t-\t-\tMacOSX.sdk/usr/include/objc/NSObject.h:1\n\
             Test\t-\tfoo:bar:\tvoid\tid;;id\t-\tMacOSX.sdk/usr/include/objc/NSObject.h:2\n",
        ),
        (
            "malformed return type",
            "Test\t@\t-\t-\t-\t-\tMacOSX.sdk/usr/include/objc/NSObject.h:1\n\
             Test\t-\tinit\tinstancetype;\t-\t-\tMacOSX.sdk/usr/include/objc/NSObject.h:2\n",
        ),
        (
            "bad property name",
            "Test\t@\t-\t-\t-\t-\tMacOSX.sdk/usr/include/objc/NSObject.h:1\n\
             Test\t-\tvalue\tid\t-\tbad-name\tMacOSX.sdk/usr/include/objc/NSObject.h:2\n",
        ),
        (
            "property setter with two arguments",
            "Test\t@\t-\t-\t-\t-\tMacOSX.sdk/usr/include/objc/NSObject.h:1\n\
             Test\t-\tsetPair:with:\tvoid\tid;id\tpair\tMacOSX.sdk/usr/include/objc/NSObject.h:2\n",
        ),
        (
            "duplicate property getter",
            "Test\t@\t-\t-\t-\t-\tMacOSX.sdk/usr/include/objc/NSObject.h:1\n\
             Test\t-\tvalue\tid\t-\tvalue\tMacOSX.sdk/usr/include/objc/NSObject.h:2\n\
             Test\t-\tvalueAgain\tid\t-\tvalue\tMacOSX.sdk/usr/include/objc/NSObject.h:3\n",
        ),
        (
            "duplicate property setter",
            "Test\t@\t-\t-\t-\t-\tMacOSX.sdk/usr/include/objc/NSObject.h:1\n\
             Test\t-\tsetValue:\tvoid\tid\tvalue\tMacOSX.sdk/usr/include/objc/NSObject.h:2\n\
             Test\t-\tsetValueAgain:\tvoid\tid\tvalue\tMacOSX.sdk/usr/include/objc/NSObject.h:3\n",
        ),
        (
            "function row with a class",
            "Test\tf\tNSApplicationMain\tint\tint;const char **\t-\tMacOSX.sdk/usr/include/objc/NSObject.h:1\n",
        ),
        (
            "function row with a property",
            "-\tf\tNSStringFromClass\tNSString *\tClass\tname\tMacOSX.sdk/usr/include/objc/NSObject.h:1\n",
        ),
        (
            "duplicate function",
            "-\tf\tNSStringFromClass\tNSString *\tClass\t-\tMacOSX.sdk/usr/include/objc/NSObject.h:1\n\
             -\tf\tNSStringFromClass\tNSString *\tClass\t-\tMacOSX.sdk/usr/include/objc/NSObject.h:2\n",
        ),
    ];

    for (name, source) in cases {
        assert!(parse(source).is_err(), "{name} should be rejected");
    }
}

#[test]
fn parser_accepts_comments_blank_lines_and_crlf() {
    let source = "# comment\r\n\r\nTest\t@\t-\t-\t-\t-\tMacOSX.sdk/usr/include/objc/NSObject.h:5\r\nTest\t-\tfoo:\tvoid\tid\t-\tMacOSX.sdk/usr/include/objc/NSObject.h:6\r\n";
    assert!(parse(source).is_ok());
}

#[test]
fn parser_reports_the_offending_line() {
    let source = "Test\t@\t-\t-\t-\t-\tMacOSX.sdk/usr/include/objc/NSObject.h:1\nTest\t?\tfoo\tvoid\t-\t-\tMacOSX.sdk/usr/include/objc/NSObject.h:2\n";
    let error = parse(source).err().expect("error");
    assert!(error.contains("line 2"), "{error}");
    assert!(error.contains("kind"), "{error}");
}

#[test]
fn broadened_appkit_foundation_surface() {
    // NSWindow bootstrap: alloc from NSObject, designated initializer on
    // NSWindow, content view / delegate properties, key window state.
    let window_alloc = class_method("NSWindow", "alloc").expect("+[NSWindow alloc]");
    assert_eq!(window_alloc.class, "NSObject");
    assert_eq!(window_alloc.returns, "instancetype");

    let window_init = instance_method("NSWindow", "initWithContentRect:styleMask:backing:defer:")
        .expect("-[NSWindow initWithContentRect:styleMask:backing:defer:]");
    assert_eq!(window_init.class, "NSWindow");
    assert_eq!(window_init.returns, "instancetype");
    assert_eq!(
        window_init.arguments,
        &["NSRect", "NSWindowStyleMask", "NSBackingStoreType", "BOOL"]
    );
    assert_eq!(window_init.property, None);
    assert_origin(window_init.origin, APPKIT_NSWINDOW, 293);

    let content_view = property("NSWindow", "contentView").expect("NSWindow contentView");
    assert_eq!(content_view.selector, "contentView");
    assert_eq!(content_view.returns, "NSView *");
    assert_eq!(content_view.property, Some("contentView"));
    let set_content_view = property_setter("NSWindow", "contentView").expect("setContentView:");
    assert_eq!(set_content_view.selector, "setContentView:");
    assert_eq!(set_content_view.arguments, &["NSView *"]);
    assert_eq!(set_content_view.returns, "void");
    assert_eq!(set_content_view.property, Some("contentView"));

    let window_delegate = property("NSWindow", "delegate").expect("NSWindow delegate");
    assert_eq!(window_delegate.returns, "id<NSWindowDelegate>");
    assert_eq!(window_delegate.class, "NSWindow");

    let key_window = instance_method("NSWindow", "isKeyWindow").expect("-[NSWindow isKeyWindow]");
    assert_eq!(key_window.returns, "BOOL");
    assert_eq!(key_window.property, Some("keyWindow"));
    let key_window_prop = property("NSWindow", "keyWindow").expect("keyWindow property");
    assert_eq!(key_window_prop.selector, "isKeyWindow");
    assert!(std::ptr::eq(key_window_prop, key_window));
    assert_eq!(getter_property("NSWindow", "isKeyWindow"), Some("keyWindow"));

    let order_front = instance_method("NSWindow", "makeKeyAndOrderFront:")
        .expect("-[NSWindow makeKeyAndOrderFront:]");
    assert_eq!(order_front.returns, "void");
    assert_eq!(order_front.arguments, &["id"]);
    assert_eq!(order_front.property, None);

    let title = property("NSWindow", "title").expect("NSWindow title");
    assert_eq!(title.returns, "NSString *");
    assert_eq!(property_setter("NSWindow", "title").expect("setTitle:").arguments, &["NSString *"]);

    // NSView hierarchy: NSButton/NSImageView/NSTextField -> NSControl -> NSView.
    assert_eq!(superclass("NSButton"), Some("NSControl"));
    assert_eq!(superclass("NSControl"), Some("NSView"));
    assert_eq!(superclass("NSView"), Some("NSResponder"));
    let view_frame = instance_method("NSButton", "frame").expect("NSButton frame via NSView");
    assert_eq!(view_frame.class, "NSView");
    assert_eq!(view_frame.returns, "NSRect");
    assert_eq!(view_frame.property, Some("frame"));

    let add_subview = instance_method("NSButton", "addSubview:").expect("addSubview: via NSView");
    assert_eq!(add_subview.class, "NSView");
    assert_eq!(add_subview.arguments, &["NSView *"]);

    // Class factories with explicit class-pointer return types.
    let label = class_method("NSColor", "labelColor").expect("+[NSColor labelColor]");
    assert_eq!(label.returns, "NSColor *");
    assert!(label.arguments.is_empty());
    let srgb = class_method("NSColor", "colorWithSRGBRed:green:blue:alpha:")
        .expect("+[NSColor colorWithSRGBRed:green:blue:alpha:]");
    assert_eq!(srgb.returns, "NSColor *");
    assert_eq!(srgb.arguments, &["CGFloat", "CGFloat", "CGFloat", "CGFloat"]);

    let status_bar = class_method("NSStatusBar", "systemStatusBar").expect("systemStatusBar");
    assert_eq!(status_bar.returns, "NSStatusBar *");
    let item = instance_method("NSStatusBar", "statusItemWithLength:")
        .expect("-[NSStatusBar statusItemWithLength:]");
    assert_eq!(item.returns, "NSStatusItem *");
    assert_eq!(item.arguments, &["CGFloat"]);
    let button = instance_method("NSStatusItem", "button").expect("-[NSStatusItem button]");
    assert_eq!(button.returns, "NSStatusBarButton *");
    assert_eq!(button.property, Some("button"));

    // Panel inheritance: NSOpenPanel -> NSSavePanel -> NSPanel -> NSWindow.
    let run_modal = instance_method("NSOpenPanel", "runModal").expect("-[NSOpenPanel runModal]");
    assert_eq!(run_modal.class, "NSSavePanel");
    assert_eq!(run_modal.returns, "NSModalResponse");

    // NSAlert, NSWorkspace, NSImage, NSFont, NSLayoutConstraint.
    let alert_error = class_method("NSAlert", "alertWithError:").expect("+[NSAlert alertWithError:]");
    assert_eq!(alert_error.returns, "NSAlert *");
    assert_eq!(alert_error.arguments, &["NSError *"]);
    let alert_modal = instance_method("NSAlert", "runModal").expect("-[NSAlert runModal]");
    assert_eq!(alert_modal.returns, "NSModalResponse");

    let workspace = class_method("NSWorkspace", "sharedWorkspace").expect("+[NSWorkspace sharedWorkspace]");
    assert_eq!(workspace.returns, "NSWorkspace *");
    let open_app =
        instance_method("NSWorkspace", "openApplicationAtURL:configuration:completionHandler:")
            .expect("openApplicationAtURL:configuration:completionHandler:");
    assert_eq!(open_app.returns, "void");
    assert_eq!(open_app.arguments.len(), 3);
    assert_eq!(open_app.arguments[0], "NSURL *");
    assert_eq!(open_app.arguments[1], "NSWorkspaceOpenConfiguration *");

    let symbol_config = class_method("NSImageSymbolConfiguration", "configurationWithPointSize:weight:")
        .expect("configurationWithPointSize:weight:");
    assert_eq!(symbol_config.returns, "instancetype");
    assert_eq!(symbol_config.arguments, &["CGFloat", "NSFontWeight"]);

    let font = class_method("NSFont", "monospacedDigitSystemFontOfSize:weight:")
        .expect("monospacedDigitSystemFontOfSize:weight:");
    assert_eq!(font.returns, "NSFont *");
    assert_eq!(font.arguments, &["CGFloat", "NSFontWeight"]);

    // Constraint factories are declared on NSLayoutAnchor (NSLayoutXAxisAnchor
    // etc. inherit them); the static activation helpers on NSLayoutConstraint.
    let constraint = instance_method("NSLayoutXAxisAnchor", "constraintEqualToAnchor:")
        .expect("-[NSLayoutXAxisAnchor constraintEqualToAnchor:]");
    assert_eq!(constraint.class, "NSLayoutAnchor");
    assert_eq!(constraint.returns, "NSLayoutConstraint *");
    assert_eq!(constraint.arguments, &["NSLayoutAnchor<AnchorType> *"]);
    let activate = class_method("NSLayoutConstraint", "activateConstraints:")
        .expect("+[NSLayoutConstraint activateConstraints:]");
    assert_eq!(activate.arguments, &["NSArray<NSLayoutConstraint *> *"]);
    assert_eq!(activate.returns, "void");
    // `@property (getter=isActive) BOOL active` on NSLayoutConstraint.
    let active = property("NSLayoutConstraint", "active").expect("NSLayoutConstraint active");
    assert_eq!(active.selector, "isActive");
    assert_eq!(active.returns, "BOOL");
    assert_eq!(active.property, Some("active"));
    let set_active = property_setter("NSLayoutConstraint", "active").expect("NSLayoutConstraint setActive:");
    assert_eq!(set_active.selector, "setActive:");
    assert_eq!(set_active.arguments, &["BOOL"]);

    // NSMenu / NSMenuItem, NSEvent, NSAnimationContext callback block, NSUserDefaults.
    let menu_item = instance_method("NSMenu", "addItemWithTitle:action:keyEquivalent:")
        .expect("-[NSMenu addItemWithTitle:action:keyEquivalent:]");
    assert_eq!(menu_item.returns, "NSMenuItem *");
    assert_eq!(menu_item.arguments, &["NSString *", "SEL", "NSString *"]);
    let separator = class_method("NSMenuItem", "separatorItem").expect("+[NSMenuItem separatorItem]");
    assert_eq!(separator.returns, "NSMenuItem *");
    let event = property("NSEvent", "keyCode").expect("NSEvent keyCode");
    assert_eq!(event.returns, "unsigned short");
    let animation = class_method("NSAnimationContext", "runAnimationGroup:")
        .expect("+[NSAnimationContext runAnimationGroup:]");
    assert_eq!(animation.arguments.len(), 1);
    assert!(animation.arguments[0].starts_with("void (^)"));
    let defaults = class_method("NSUserDefaults", "standardUserDefaults")
        .expect("+[NSUserDefaults standardUserDefaults]");
    assert_eq!(defaults.returns, "NSUserDefaults *");
    let stored = instance_method("NSUserDefaults", "objectForKey:").expect("objectForKey:");
    assert_eq!(stored.returns, "id");
    assert_eq!(stored.arguments, &["NSString *"]);

    // Properties that the table records with `is...` getter selectors.
    let active = property("NSApplication", "active").expect("NSApplication active");
    assert_eq!(active.selector, "isActive");
    assert_eq!(getter_property("NSApplication", "isActive"), Some("active"));
    assert_eq!(getter_property("NSApplication", "active"), None);
    assert_eq!(getter_property("NSApplication", "setDelegate:"), None);
    assert_eq!(getter_property("NSApplication", "run"), None);

    // A private-storage property with explicit accessors keeps the public name.
    let is_template = instance_method("NSImage", "isTemplate").expect("-[NSImage isTemplate]");
    assert_eq!(is_template.returns, "BOOL");
    assert_eq!(is_template.property, Some("template"));
    let set_template = instance_method("NSImage", "setTemplate:").expect("-[NSImage setTemplate:]");
    assert_eq!(set_template.property, Some("template"));
    assert_eq!(set_template.arguments, &["BOOL"]);
    assert_eq!(property("NSImage", "template").map(|m| m.selector), Some("isTemplate"));
    assert_eq!(property_setter("NSImage", "template").map(|m| m.selector), Some("setTemplate:"));

    // NSObject inheritance from a deeper subclass.
    let description = instance_method("NSButton", "description").expect("NSObject description");
    assert_eq!(description.class, "NSObject");
    let dealloc = instance_method("NSWindow", "dealloc").expect("-[NSWindow dealloc]");
    assert_eq!(dealloc.class, "NSObject");
    assert_eq!(dealloc.returns, "void");
    let is_equal = instance_method("NSColor", "isEqual:").expect("-[NSColor isEqual:]");
    assert_eq!(is_equal.class, "NSObject");
    assert_eq!(is_equal.returns, "BOOL");
    assert_eq!(is_equal.arguments, &["id"]);

    // Lookups that do not exist remain unknown.
    assert!(class_method("NSWindow", "sharedApplication").is_none());
    assert!(instance_method("NSWindow", "statusItemWithLength:").is_none());
    assert!(instance_method("NSStatusBar", "button").is_none());
    assert!(instance_method("NSColor", "run").is_none());
    assert!(class_method("NSObject", "labelColor").is_none());
    assert!(instance_method("UIApplication", "run").is_none());
}

#[test]
fn declared_hierarchy_is_complete_and_rooted_at_nsobject() {
    let types: Vec<&str> = all_types().collect();
    assert!(types.len() >= 125, "expected the broadened table, got {}", types.len());
    assert!(types.contains(&"NSObject"));
    for name in [
        "NSWindow", "NSPanel", "NSWindowController", "NSView", "NSControl", "NSButton", "NSTextField",
        "NSImageView", "NSStackView", "NSGridView", "NSSlider", "NSSegmentedControl", "NSPopUpButton",
        "NSVisualEffectView", "NSBox", "NSStatusBar", "NSStatusItem", "NSStatusBarButton", "NSMenu",
        "NSMenuItem", "NSTrackingArea", "NSScreen", "NSAlert", "NSWorkspace", "NSOpenPanel",
        "NSSavePanel", "NSImage", "NSImageSymbolConfiguration", "NSBezierPath", "NSColor", "NSFont",
        "NSAppearance", "NSEvent", "NSAnimation", "NSAnimationContext", "NSPasteboard",
        "NSPasteboardItem", "NSDraggingItem", "NSDraggingSession", "NSText", "NSMutableParagraphStyle",
        "NSLayoutConstraint", "NSLayoutAnchor", "NSLayoutDimension", "NSBundle", "NSFileManager",
        "NSUserDefaults", "NSNotificationCenter", "NSString", "NSMutableString", "NSAttributedString",
        "NSURL", "NSArray", "NSDictionary", "NSValue", "NSNumber", "NSIndexSet", "NSDate", "NSTimer",
        "NSRunningApplication", "NSError", "NSUUID", "NSCache", "NSData", "NSOperation", "NSOperationQueue",
        "CALayer", "CAAnimation", "CABasicAnimation", "CAMediaTimingFunction", "CATransaction",
        "CIFilter", "CIContext", "CIImage", "NSWindowDelegate", "NSTextFieldDelegate", "NSMenuDelegate",
        "NSDraggingSource", "NSDraggingDestination", "NSMenuItemValidation",
    ] {
        assert!(is_known_type(name), "{name} should be declared");
    }
    for name in types {
        assert!(type_origin(name).is_some(), "{name} lacks an origin");
        let mut current = Some(name);
        let mut root = None;
        let mut steps = 0;
        while let Some(class) = current {
            steps += 1;
            assert!(steps <= 12, "{name} hierarchy is unexpectedly deep or cyclic");
            match superclass(class) {
                Some(parent) => current = Some(parent),
                None => {
                    root = Some(class);
                    break;
                }
            }
        }
        assert_eq!(root, Some("NSObject"), "{name} does not chain to NSObject");
    }
    // No selectors declared by the table are lost to ordering.
    for entry in all_methods() {
        assert_eq!(method(entry.class, entry.class_method, entry.selector), Some(entry));
        assert!(is_known_type(entry.class));
    }
    for entry in all_functions() {
        assert_eq!(function(entry.name), Some(entry));
    }
}

#[test]
fn property_accessors_and_getter_names() {
    // Most properties use the default accessor names.
    let title = property("NSView", "toolTip").expect("NSView toolTip");
    assert_eq!(title.selector, "toolTip");
    assert_eq!(title.returns, "NSString *");

    // A declared write-only property resolves to its setter row.
    let menu_item_title = property("NSMenuItem", "title").expect("NSMenuItem title");
    assert_eq!(menu_item_title.selector, "title");
    assert_eq!(menu_item_title.returns, "NSString *");

    // Class properties: +systemStatusBar, +sharedApplication.
    let shared = property_getter("NSApplication", "sharedApplication").expect("sharedApplication getter");
    assert_eq!(shared.selector, "sharedApplication");
    assert!(shared.class_method);
    assert_eq!(property_setter("NSApplication", "sharedApplication"), None);

    // Inherited getters and setters.
    let button_frame = property_getter("NSButton", "frame").expect("NSButton frame getter");
    assert_eq!(button_frame.class, "NSView");
    let button_state = instance_method("NSButton", "state").expect("NSButton state");
    assert_eq!(button_state.returns, "NSControlStateValue");
    assert_eq!(button_state.property, Some("state"));
    let set_button_state = property_setter("NSButton", "state").expect("NSButton setState:");
    assert_eq!(set_button_state.arguments, &["NSControlStateValue"]);

    // Property names map both directions for inherited readwrite properties.
    let hidden = property_getter("NSButton", "hidden").expect("NSButton hidden getter");
    assert_eq!(hidden.selector, "isHidden");
    assert_eq!(hidden.class, "NSView");
    let set_hidden = property_setter("NSButton", "hidden").expect("NSButton hidden setter");
    assert_eq!(set_hidden.selector, "setHidden:");
    assert_eq!(set_hidden.arguments, &["BOOL"]);

    // Unknown properties and selectors are not guessed.
    assert!(property_getter("NSWindow", "doesNotExist").is_none());
    assert!(property_setter("NSWindow", "doesNotExist").is_none());
    assert_eq!(property_getter("NSWindow", "title").map(|m| m.returns), Some("NSString *"));
    assert_eq!(property_setter("NSWindow", "title").map(|m| m.arguments), Some(&["NSString *"][..]));
}

#[test]
fn nsapp_global_is_declared_with_its_sdk_pointer_type() {
    // APPKIT_EXTERN __kindof NSApplication * _Null_unspecified NSApp
    // NS_SWIFT_UI_ACTOR; -> normalized to "NSApplication *".
    assert_eq!(
        global("NSApp"),
        Some(&Global {
            name: "NSApp",
            returns: "NSApplication *",
            origin: "MacOSX.sdk/System/Library/Frameworks/AppKit.framework/Versions/C/Headers/NSApplication.h:191",
        })
    );
    // Only names the table declares as globals resolve; a class name or a
    // UIKit shared-application spelling (a class property, not a global
    // variable) is not invented.
    for name in ["NSApplication", "NSApplicationName", "UIApplication", "NSAppKitVersionNumber", ""] {
        assert_eq!(global(name), None, "{name}");
    }
    for entry in all_globals() {
        assert_eq!(global(entry.name), Some(entry));
        assert!(entry.returns.ends_with(" *"), "{}", entry.returns);
        let (path, line) = entry.origin.rsplit_once(':').expect("origin has a line");
        assert!(path.starts_with("MacOSX.sdk/") && path.ends_with(".h"));
        assert!(line.parse::<u32>().is_ok_and(|number| number > 0));
    }
}

#[test]
fn parser_reads_global_rows_and_rejects_malformed_ones() {
    let valid = "\
Test\t@\t-\t-\t-\t-\tMacOSX.sdk/usr/include/objc/NSObject.h:1\n\
-\tg\tShared\tTest *\t-\t-\tMacOSX.sdk/usr/include/objc/NSObject.h:9\n";
    let api = parse(valid).expect("valid global row");
    assert_eq!(api.globals.len(), 1);
    assert_eq!(api.globals[0].name, "Shared");
    assert_eq!(api.globals[0].returns, "Test *");

    let cases: &[(&str, &str)] = &[
        (
            "global with a class",
            "Test\tg\tShared\tTest *\t-\t-\tMacOSX.sdk/usr/include/objc/NSObject.h:1\n",
        ),
        (
            "global without pointer type",
            "-\tg\tShared\tTest\t-\t-\tMacOSX.sdk/usr/include/objc/NSObject.h:1\n",
        ),
        (
            "global with arguments",
            "-\tg\tShared\tTest *\tid\t-\tMacOSX.sdk/usr/include/objc/NSObject.h:1\n",
        ),
        (
            "global with a property",
            "-\tg\tShared\tTest *\t-\tvalue\tMacOSX.sdk/usr/include/objc/NSObject.h:1\n",
        ),
        (
            "global with a malformed name",
            "-\tg\tSh-ared\tTest *\t-\t-\tMacOSX.sdk/usr/include/objc/NSObject.h:1\n",
        ),
        (
            "duplicate global",
            "-\tg\tShared\tTest *\t-\t-\tMacOSX.sdk/usr/include/objc/NSObject.h:1\n\
             -\tg\tShared\tTest *\t-\t-\tMacOSX.sdk/usr/include/objc/NSObject.h:2\n",
        ),
    ];
    for (name, source) in cases {
        assert!(parse(source).is_err(), "{name} should be rejected");
    }
}
