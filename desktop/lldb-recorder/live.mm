// Generic LLDB-backed debugger / snapshot / recorder process for Studio.
//
// Line-delimited JSON on stdin/stdout, one reply per request. No target path,
// program layout or program semantics are embedded here: the host sends the
// executable, addresses, and step budget, and receives generic register,
// memory-map, snapshot, memory-diff and single-step records.
//
// LLDB is driven exclusively through the SB* API (SBDebugger, SBTarget,
// SBProcess, SBThread, SBFrame, SBValue, SBMemoryRegionInfo, SBBreakpoint,
// SBAddress). No command interpreter or expression evaluation is used.
#import <Foundation/Foundation.h>
#include <lldb/API/LLDB.h>

#include <algorithm>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <exception>
#include <map>
#include <stdexcept>
#include <string>
#include <vector>
#include <unistd.h>

using namespace lldb;

struct Fail : std::runtime_error {
    using std::runtime_error::runtime_error;
};

namespace {

constexpr uint64_t kMiB = 1024 * 1024;
constexpr uint32_t kMaxSteps = 2048;
// Snapshot budgets: bytes actually copied into the reply. Regions larger than
// the per-region cap are listed as truncated without reading any bytes.
constexpr uint64_t kDefaultRegionCap = 8 * kMiB;
constexpr uint64_t kMaxRegionCap = 32 * kMiB;
constexpr uint64_t kDefaultTotalCap = 32 * kMiB;
constexpr uint64_t kMaxTotalCap = 96 * kMiB; // stays under the host's 256 MiB line limit
// Write-watch budgets used while single-stepping. Re-reading every watched byte
// after each instruction is the only generic way to observe writes without
// hardware watchpoints.
constexpr uint64_t kDefaultWatchTotal = 8 * kMiB;
constexpr uint64_t kMaxWatchTotal = 64 * kMiB;
constexpr uint64_t kWatchRegionCap = 4 * kMiB;
constexpr uint64_t kChunk = 256 * 1024; // bounded ReadMemory chunks
constexpr uint64_t kStackBelow = 64 * 1024;
constexpr uint64_t kStackAbove = 16 * 1024;
constexpr uint64_t kPage = 4096;

// ---------------------------------------------------------------------------
// JSON / string helpers

NSString *ns(const std::string &s) {
    if (s.empty()) return @"";
    NSString *r = [[NSString alloc] initWithBytes:s.data() length:s.size() encoding:NSUTF8StringEncoding];
    return r ?: @"";
}

NSString *hex64(uint64_t v) {
    return [NSString stringWithFormat:@"0x%llx", (unsigned long long)v];
}

NSString *hex_bytes(const std::vector<uint8_t> &data) {
    if (data.empty()) return @"";
    static const char digits[] = "0123456789abcdef";
    std::string out(data.size() * 2, '\0');
    for (size_t i = 0; i < data.size(); ++i) {
        out[2 * i] = digits[data[i] >> 4];
        out[2 * i + 1] = digits[data[i] & 0x0f];
    }
    NSString *r = [[NSString alloc] initWithBytes:out.data() length:out.size() encoding:NSASCIIStringEncoding];
    return r ?: @"";
}

std::string std_string(id value, const char *what) {
    if (![value isKindOfClass:NSString.class]) throw Fail(std::string("missing or invalid ") + what);
    const char *p = [(NSString *)value UTF8String];
    return p ? p : "";
}

bool parse_hex_digit(char c, uint64_t &out) {
    if (c >= '0' && c <= '9') { out = (uint64_t)(c - '0'); return true; }
    if (c >= 'a' && c <= 'f') { out = (uint64_t)(c - 'a' + 10); return true; }
    if (c >= 'A' && c <= 'F') { out = (uint64_t)(c - 'A' + 10); return true; }
    return false;
}

uint64_t parse_address(NSString *text, const char *what) {
    if (![text isKindOfClass:NSString.class]) throw Fail(std::string("missing or invalid ") + what);
    const char *raw = text.UTF8String;
    if (!raw) throw Fail(std::string("invalid ") + what);
    std::string s(raw);
    if (s.size() > 2 && s[0] == '0' && (s[1] == 'x' || s[1] == 'X')) s = s.substr(2);
    if (s.empty() || s.size() > 16) throw Fail(std::string("invalid ") + what);
    uint64_t value = 0;
    for (char c : s) {
        uint64_t digit = 0;
        if (!parse_hex_digit(c, digit)) throw Fail(std::string("invalid ") + what);
        value = (value << 4) | digit;
    }
    return value;
}

uint64_t option_limit(NSDictionary *request, NSString *key, uint64_t fallback, uint64_t maximum) {
    id value = request[key];
    if (!value || value == NSNull.null) return fallback;
    if (![value isKindOfClass:NSNumber.class]) throw Fail("invalid numeric option");
    double number = [(NSNumber *)value doubleValue];
    if (!(number > 0)) return fallback;
    if (number >= (double)maximum) return maximum;
    return (uint64_t)number;
}

void send(id reply) {
    NSError *error = nil;
    NSData *data = [NSJSONSerialization dataWithJSONObject:reply options:0 error:&error];
    if (!data) {
        static const char fallback[] = "{\"error\":\"cannot encode reply\"}\n";
        fwrite(fallback, 1, sizeof(fallback) - 1, stdout);
        fflush(stdout);
        return;
    }
    fwrite(data.bytes, 1, data.length, stdout);
    fputc('\n', stdout);
    fflush(stdout);
}

// Returns nil on end of input (sets *eof). Requests are small; replies may be
// tens of MiB and are written with a single fwrite + fflush by send().
NSDictionary *receive(bool *eof) {
    *eof = false;
    char *line = nullptr;
    size_t capacity = 0;
    ssize_t length = getline(&line, &capacity, stdin);
    if (length < 0) {
        free(line);
        *eof = true;
        return nil;
    }
    while (length > 0 && (line[length - 1] == '\n' || line[length - 1] == '\r')) line[--length] = '\0';
    if (length == 0) {
        free(line);
        throw Fail("empty request");
    }
    if (length > 4 * 1024 * 1024) {
        free(line);
        throw Fail("request too large");
    }
    NSError *error = nil;
    NSData *data = [NSData dataWithBytesNoCopy:line length:(NSUInteger)length freeWhenDone:NO];
    id message = [NSJSONSerialization JSONObjectWithData:data options:0 error:&error];
    free(line);
    if (![message isKindOfClass:NSDictionary.class]) throw Fail("invalid request JSON");
    return (NSDictionary *)message;
}

// ---------------------------------------------------------------------------
// Session state

struct Session {
    SBDebugger debugger;
    SBTarget target;
    SBProcess process;
    SBModule module; // executable module of the launched target
    std::string modulePath;
    SBListener listener;
    bool launched = false;
    std::map<uint64_t, break_id_t> breakpoints; // file address -> breakpoint id
};

void teardown(Session &session) {
    if (session.process.IsValid()) {
        StateType state = session.process.GetState();
        if (state != eStateExited && state != eStateDetached) session.process.Kill();
        session.process = SBProcess();
    }
    if (session.target.IsValid()) {
        session.debugger.DeleteTarget(session.target);
        session.target = SBTarget();
    }
    session.module = SBModule();
    session.modulePath.clear();
    session.launched = false;
    session.breakpoints.clear();
}

bool is_stopped_state(StateType state) {
    return state == eStateStopped || state == eStateCrashed;
}

void require_stopped(Session &session, const char *what) {
    if (!session.launched || !session.process.IsValid())
        throw Fail(std::string(what) + ": no running process");
    StateType state = session.process.GetState();
    if (state == eStateExited || state == eStateDetached)
        throw Fail(std::string(what) + ": process has exited");
    if (!is_stopped_state(state)) throw Fail(std::string(what) + ": process is not stopped");
}

// ---------------------------------------------------------------------------
// Registers, frames, modules

NSArray<NSString *> *gpr_names() {
    static NSArray<NSString *> *names = @[
        @"rax", @"rbx", @"rcx", @"rdx", @"rsi", @"rdi", @"rbp", @"rsp",
        @"r8", @"r9", @"r10", @"r11", @"r12", @"r13", @"r14", @"r15",
        @"rip", @"rflags"
    ];
    return names;
}

bool read_register(SBFrame frame, const char *name, uint64_t &out) {
    SBValue value = frame.FindRegister(name);
    if (value.IsValid() && value.GetError().Success()) {
        out = value.GetValueAsUnsigned(0);
        return true;
    }
    return false;
}

// Raw live x86_64 GPRs + flags for a frame (SBFrame::FindRegister).
std::map<std::string, uint64_t> gather_register_values(SBFrame frame) {
    std::map<std::string, uint64_t> values;
    if (!frame.IsValid()) return values;
    for (NSString *name in gpr_names()) {
        uint64_t value = 0;
        if (read_register(frame, name.UTF8String, value)) {
            values[name.UTF8String] = value;
        } else if ([name isEqualToString:@"rip"]) {
            values["rip"] = (uint64_t)frame.GetPC();
        }
    }
    return values;
}

// Register maps are lowercase names -> lowercase 0x-prefixed hex strings.
NSMutableDictionary *registers_json(const std::map<std::string, uint64_t> &values) {
    NSMutableDictionary *regs = [NSMutableDictionary dictionary];
    for (const auto &entry : values) regs[ns(entry.first)] = hex64(entry.second);
    return regs;
}

NSMutableDictionary *gather_registers(SBFrame frame) {
    return registers_json(gather_register_values(frame));
}

std::string filespec_path(SBFileSpec spec) {
    std::vector<char> buffer(4097, 0);
    spec.GetPath(buffer.data(), buffer.size() - 1);
    return std::string(buffer.data());
}

std::string module_basename(const SBModule &module) {
    if (!module.IsValid()) return "";
    SBFileSpec spec = module.GetFileSpec();
    const char *name = spec.GetFilename();
    return name ? name : "";
}

struct StopLoc {
    uint64_t pc = 0;
    bool in_target = false;
    std::string module_name;
};

// PC convention: the module file address (unslid Mach-O address used by the
// host and disassembler) when the frame is inside the target module; otherwise
// the raw load address from LLDB.
StopLoc locate_frame(SBFrame frame, const Session &session) {
    StopLoc loc;
    if (!frame.IsValid()) return loc;
    SBAddress address = frame.GetPCAddress();
    SBModule module = address.GetModule();
    if (module.IsValid()) loc.module_name = module_basename(module);
    if (module.IsValid() && session.module.IsValid() && module == session.module) {
        addr_t file_address = address.GetFileAddress();
        if (file_address != LLDB_INVALID_ADDRESS) {
            loc.pc = (uint64_t)file_address;
            loc.in_target = true;
            return loc;
        }
    }
    loc.pc = (uint64_t)frame.GetPC();
    return loc;
}

// Prefer the selected thread; fall back to the first thread with a real stop
// reason and make it selected so subsequent stepping targets it.
SBThread select_thread(SBProcess &process) {
    SBThread selected = process.GetSelectedThread();
    if (selected.IsValid()) {
        StopReason reason = selected.GetStopReason();
        if (reason != eStopReasonNone && reason != eStopReasonInvalid) return selected;
    }
    uint32_t count = process.GetNumThreads();
    for (uint32_t i = 0; i < count; ++i) {
        SBThread thread = process.GetThreadAtIndex(i);
        if (!thread.IsValid()) continue;
        StopReason reason = thread.GetStopReason();
        if (reason != eStopReasonNone && reason != eStopReasonInvalid) {
            process.SetSelectedThread(thread);
            return thread;
        }
    }
    if (!selected.IsValid() && count > 0) selected = process.GetThreadAtIndex(0);
    return selected;
}

NSArray *threads_list(SBProcess &process, const Session &session) {
    NSMutableArray *list = [NSMutableArray array];
    uint32_t count = process.GetNumThreads();
    for (uint32_t i = 0; i < count; ++i) {
        SBThread thread = process.GetThreadAtIndex(i);
        if (!thread.IsValid()) continue;
        SBFrame frame = thread.GetFrameAtIndex(0);
        StopLoc loc = locate_frame(frame, session);
        const char *name = thread.GetName();
        [list addObject:@{
            @"id": @((uint64_t)thread.GetThreadID()),
            @"pc": hex64(loc.pc),
            @"name": name ? ns(name) : @"",
        }];
    }
    return list;
}

// ---------------------------------------------------------------------------
// Memory map helpers

// Read up to `size` bytes in bounded chunks. Stops at the first unreadable
// chunk and keeps the readable prefix; *complete is true only for a full read.
std::vector<uint8_t> read_bytes(SBProcess &process, uint64_t address, uint64_t size, bool *complete) {
    std::vector<uint8_t> out;
    uint64_t done = 0;
    bool full = true;
    while (done < size) {
        size_t chunk = (size_t)std::min<uint64_t>(kChunk, size - done);
        size_t before = out.size();
        out.resize(before + chunk);
        SBError error;
        size_t got = process.ReadMemory(address + done, out.data() + before, chunk, error);
        if (got > chunk) got = chunk;
        out.resize(before + got);
        done += got;
        if (!error.Success() || got < chunk) {
            full = false;
            break;
        }
    }
    if (complete) *complete = full && done == size;
    return out;
}

struct RegionInfo {
    uint64_t base = 0;
    uint64_t end = 0;
    bool readable = false;
    bool writable = false;
    bool executable = false;
    std::string name;
    std::vector<uint8_t> data;
    bool truncated = false;
};

// SBProcess::GetMemoryRegions enumerates the process memory map; each entry
// comes from SBMemoryRegionInfo (base/end/protections/name).
std::vector<RegionInfo> collect_regions(SBProcess &process) {
    std::vector<RegionInfo> regions;
    SBMemoryRegionInfoList list = process.GetMemoryRegions();
    uint32_t count = list.GetSize();
    for (uint32_t i = 0; i < count; ++i) {
        SBMemoryRegionInfo info;
        if (!list.GetMemoryRegionAtIndex(i, info)) continue;
        uint64_t base = info.GetRegionBase();
        uint64_t end = info.GetRegionEnd();
        if (end <= base) continue;
        RegionInfo region;
        region.base = base;
        region.end = end;
        region.readable = info.IsReadable();
        region.writable = info.IsWritable();
        region.executable = info.IsExecutable();
        const char *name = info.GetName();
        if (name) region.name = name;
        regions.push_back(std::move(region));
    }
    return regions;
}

std::string perm_string(const RegionInfo &region) {
    char perm[4] = {
        region.readable ? 'r' : '-',
        region.writable ? 'w' : '-',
        region.executable ? 'x' : '-',
        '\0'
    };
    return std::string(perm);
}

struct Interval {
    uint64_t start = 0;
    uint64_t end = 0;
};

// Loaded address ranges of the target module's sections (SBSection::GetLoadAddress).
std::vector<Interval> module_ranges(Session &session) {
    std::vector<Interval> ranges;
    if (!session.target.IsValid() || !session.module.IsValid()) return ranges;
    size_t count = session.module.GetNumSections();
    for (size_t i = 0; i < count; ++i) {
        SBSection section = session.module.GetSectionAtIndex(i);
        if (!section.IsValid()) continue;
        addr_t load = section.GetLoadAddress(session.target);
        uint64_t size = (uint64_t)section.GetByteSize();
        if (load == LLDB_INVALID_ADDRESS || size == 0) continue;
        ranges.push_back({(uint64_t)load, (uint64_t)load + size});
    }
    return ranges;
}

bool overlaps_any(const std::vector<Interval> &ranges, uint64_t start, uint64_t end) {
    for (const Interval &range : ranges) {
        if (start < range.end && range.start < end) return true;
    }
    return false;
}

std::string lower_text(std::string text) {
    for (char &c : text) {
        if (c >= 'A' && c <= 'Z') c = (char)(c - 'A' + 'a');
    }
    return text;
}

bool looks_like_stack(const RegionInfo &region) {
    return lower_text(region.name).find("stack") != std::string::npos;
}

// Stack pointers of all stopped threads (selected thread first) used to
// prioritize stack regions and watch windows.
std::vector<uint64_t> thread_stack_pointers(SBProcess &process) {
    std::vector<uint64_t> pointers;
    SBThread selected = process.GetSelectedThread();
    auto add = [&](SBThread thread) {
        if (!thread.IsValid()) return;
        SBFrame frame = thread.GetFrameAtIndex(0);
        if (!frame.IsValid()) return;
        SBValue sp = frame.FindRegister("rsp");
        if (sp.IsValid() && sp.GetError().Success()) pointers.push_back(sp.GetValueAsUnsigned(0));
    };
    add(selected);
    uint32_t count = process.GetNumThreads();
    for (uint32_t i = 0; i < count; ++i) {
        SBThread thread = process.GetThreadAtIndex(i);
        if (!thread.IsValid() || (selected.IsValid() && thread.GetThreadID() == selected.GetThreadID()))
            continue;
        add(thread);
    }
    return pointers;
}

// ---------------------------------------------------------------------------
// Snapshot capture

struct SnapshotCap {
    uint64_t max_region = kDefaultRegionCap;
    uint64_t max_total = kDefaultTotalCap;
};

// Capture registers + readable memory regions at a stop. Regions are read in
// priority order (stacks, target module, writable data, everything else)
// within the byte budget, but reported in ascending address order. Regions
// over the per-region cap are reported with empty data and truncated=true;
// partially readable regions keep their readable prefix.
NSMutableDictionary *capture_snapshot(Session &session, const SnapshotCap &limits) {
    require_stopped(session, "snapshot");
    SBProcess &process = session.process;
    SBThread thread = select_thread(process);
    SBFrame frame = thread.GetFrameAtIndex(0);
    StopLoc loc = locate_frame(frame, session);

    std::vector<RegionInfo> regions = collect_regions(process);
    std::vector<Interval> modules = module_ranges(session);
    std::vector<uint64_t> stack_pointers = thread_stack_pointers(process);

    size_t count = regions.size();
    std::vector<size_t> order;
    std::vector<bool> queued(count, false);
    auto enqueue = [&](size_t index) {
        if (index >= count || queued[index]) return;
        queued[index] = true;
        order.push_back(index);
    };
    auto on_stack = [&](const RegionInfo &region) {
        if (looks_like_stack(region)) return true;
        for (uint64_t sp : stack_pointers) {
            if (sp >= region.base && sp < region.end) return true;
        }
        return false;
    };
    // Priority 0: the selected thread's stack. Priority 1: other stacks.
    // Priority 2: target module image. Priority 3: writable data.
    // Priority 4: remaining readable regions (e.g. shared caches, most of
    // which exceed the per-region cap and are skipped).
    if (!stack_pointers.empty()) {
        for (size_t i = 0; i < count; ++i) {
            if (regions[i].readable && stack_pointers[0] >= regions[i].base &&
                stack_pointers[0] < regions[i].end) {
                enqueue(i);
            }
        }
    }
    for (size_t i = 0; i < count; ++i) {
        if (regions[i].readable && on_stack(regions[i])) enqueue(i);
    }
    for (size_t i = 0; i < count; ++i) {
        if (regions[i].readable && overlaps_any(modules, regions[i].base, regions[i].end)) enqueue(i);
    }
    for (size_t i = 0; i < count; ++i) {
        if (regions[i].readable && regions[i].writable) enqueue(i);
    }
    for (size_t i = 0; i < count; ++i) {
        if (regions[i].readable) enqueue(i);
    }

    uint64_t remaining = limits.max_total;
    for (size_t index : order) {
        RegionInfo &region = regions[index];
        uint64_t size = region.end - region.base;
        if (size > limits.max_region) {
            region.truncated = true; // skipped: larger than the per-region cap
            continue;
        }
        if (remaining == 0) {
            region.truncated = true; // skipped: total budget exhausted
            continue;
        }
        uint64_t want = std::min(size, remaining);
        bool complete = false;
        region.data = read_bytes(process, region.base, want, &complete);
        if (region.data.size() > remaining) region.data.resize((size_t)remaining);
        remaining -= region.data.size();
        region.truncated = region.data.size() < size;
    }

    NSMutableArray *rows = [NSMutableArray array];
    bool any_truncated = false;
    uint64_t total_read = 0;
    for (const RegionInfo &region : regions) {
        if (!region.readable) continue;
        uint64_t size = region.end - region.base;
        [rows addObject:@{
            @"start": hex64(region.base),
            @"size": @(size),
            @"perm": ns(perm_string(region)),
            @"name": ns(region.name),
            @"read": @((uint64_t)region.data.size()),
            @"data": hex_bytes(region.data),
            @"truncated": @(region.truncated),
        }];
        any_truncated = any_truncated || region.truncated;
        total_read += region.data.size();
    }

    NSMutableDictionary *reply = [NSMutableDictionary dictionary];
    reply[@"state"] = @"stopped";
    reply[@"pc"] = hex64(loc.pc);
    reply[@"registers"] = gather_registers(frame);
    reply[@"regions"] = rows;
    reply[@"truncated"] = @(any_truncated);
    reply[@"totalRead"] = @(total_read);
    reply[@"thread"] = @((uint64_t)thread.GetThreadID());
    reply[@"module"] = ns(loc.module_name);
    reply[@"inTarget"] = @(loc.in_target);
    reply[@"threads"] = threads_list(process, session);
    return reply;
}

// ---------------------------------------------------------------------------
// Breakpoints

struct Armed {
    break_id_t id = 0;
    uint32_t locations = 0;
};

// Resolve a module file address through SBModule::ResolveFileAddress and set
// an instruction breakpoint on the resulting SBAddress. Re-arming an existing
// address re-enables its locations (they are disabled after a hit).
Armed arm_breakpoint(Session &session, uint64_t address) {
    if (!session.target.IsValid() || !session.module.IsValid())
        throw Fail("no target module");
    auto existing = session.breakpoints.find(address);
    if (existing != session.breakpoints.end()) {
        SBBreakpoint bp = session.target.FindBreakpointByID(existing->second);
        if (bp.IsValid()) {
            bp.SetEnabled(true);
            uint32_t count = (uint32_t)bp.GetNumLocations();
            for (uint32_t i = 0; i < count; ++i) bp.GetLocationAtIndex(i).SetEnabled(true);
            if (count > 0) return {bp.GetID(), count};
        }
        session.breakpoints.erase(existing);
    }
    bool in_section = false;
    uint64_t load_address = 0;
    size_t section_count = session.module.GetNumSections();
    for (size_t i = 0; i < section_count; ++i) {
        SBSection section = session.module.GetSectionAtIndex(i);
        if (!section.IsValid()) continue;
        // Skip unloaded segments such as __PAGEZERO (no load address).
        addr_t load_base = section.GetLoadAddress(session.target);
        if (load_base == LLDB_INVALID_ADDRESS) continue;
        addr_t file_base = section.GetFileAddress();
        uint64_t size = (uint64_t)section.GetByteSize();
        if (file_base == LLDB_INVALID_ADDRESS || size == 0) continue;
        uint64_t base = (uint64_t)file_base;
        if (address >= base && address < base + size) {
            in_section = true;
            load_address = (uint64_t)load_base + (address - base);
            break;
        }
    }
    if (!in_section) throw Fail("address is not mapped in the target module");
    SBAddress file_address = session.module.ResolveFileAddress(address);
    if (!file_address.IsValid() || file_address.GetFileAddress() != address) {
        // Some Mach-O images (e.g. ObjC-heavy executables) do not resolve
        // every address through ResolveFileAddress; map the section offset to
        // a load address and resolve that instead.
        file_address = session.target.ResolveLoadAddress(load_address);
    }
    if (!file_address.IsValid() || file_address.GetFileAddress() == LLDB_INVALID_ADDRESS)
        throw Fail("address is not mapped in the target module");
    SBBreakpoint bp = session.target.BreakpointCreateBySBAddress(file_address);
    if (!bp.IsValid() || bp.GetNumLocations() == 0) {
        if (bp.IsValid()) session.target.BreakpointDelete(bp.GetID());
        throw Fail("breakpoint has no locations");
    }
    session.breakpoints[address] = bp.GetID();
    return {bp.GetID(), (uint32_t)bp.GetNumLocations()};
}

// ---------------------------------------------------------------------------
// launch

std::vector<std::string> string_list(id value, const char *what, size_t maximum) {
    std::vector<std::string> out;
    if (!value || value == NSNull.null) return out;
    if (![value isKindOfClass:NSArray.class]) throw Fail(std::string(what) + " must be an array");
    NSArray *array = (NSArray *)value;
    if (array.count > maximum) throw Fail(std::string("too many ") + what);
    for (id item in array) {
        if (![item isKindOfClass:NSString.class]) throw Fail(std::string(what) + " entries must be strings");
        const char *raw = [(NSString *)item UTF8String];
        std::string text = raw ? raw : "";
        if (text.size() > 64 * 1024) throw Fail(std::string(what) + " entry too long");
        out.push_back(text);
    }
    return out;
}

NSDictionary *handle_launch(Session &session, NSDictionary *request) {
    std::string path = std_string(request[@"path"], "path");
    if (path.empty() || path[0] != '/' || path.size() > 4096 || path.find('\0') != std::string::npos)
        throw Fail("launch path must be an absolute path");
    std::vector<std::string> args = string_list(request[@"args"], "args", 256);
    std::vector<std::string> env = string_list(request[@"env"], "env", 512);
    for (const std::string &entry : env) {
        if (entry.find('=') == std::string::npos) throw Fail("env entries must be K=V");
    }
    bool has_path = false;
    for (const std::string &entry : env) {
        if (entry.rfind("PATH=", 0) == 0) has_path = true;
    }
    if (!has_path) env.push_back("PATH=/usr/bin:/bin");

    teardown(session);
    SBTarget target = session.debugger.CreateTarget(path.c_str());
    if (!target.IsValid()) throw Fail("cannot create target for " + path);

    // Match the executable module by its path; fall back to module index 0.
    SBModule module;
    uint32_t module_count = target.GetNumModules();
    for (uint32_t i = 0; i < module_count; ++i) {
        SBModule candidate = target.GetModuleAtIndex(i);
        if (!candidate.IsValid()) continue;
        if (filespec_path(candidate.GetFileSpec()) == path) {
            module = candidate;
            break;
        }
    }
    if (!module.IsValid() && module_count > 0) module = target.GetModuleAtIndex(0);

    // SB API convention: argv contains the program arguments only; LLDB
    // prepends the executable path as argv[0]. Child stdio goes to /dev/null
    // and the working directory is "/" so the target cannot block the protocol.
    std::vector<const char *> argv;
    for (const std::string &arg : args) argv.push_back(arg.c_str());
    argv.push_back(nullptr);
    std::vector<const char *> envp;
    for (const std::string &entry : env) envp.push_back(entry.c_str());
    envp.push_back(nullptr);

    SBListener listener;
    SBError error;
    // stop_at_entry=true gives the synchronous initial stop (dyld entry) that
    // the protocol's "ready" reply describes; no breakpoint is needed first.
    SBProcess process = target.Launch(listener, argv.data(), envp.data(),
                                      "/dev/null", "/dev/null", "/dev/null", "/",
                                      0, true, error);
    if (!error.Success() || !process.IsValid()) {
        std::string message = error.Success() ? "launch failed"
                                              : (error.GetCString() ? error.GetCString() : "launch failed");
        if (process.IsValid() && process.GetState() != eStateExited) process.Kill();
        session.debugger.DeleteTarget(target);
        throw Fail(message);
    }
    StateType state = process.GetState();
    if (state == eStateExited) {
        int status = process.GetExitStatus();
        session.debugger.DeleteTarget(target);
        throw Fail("target exited before the initial stop (status " + std::to_string(status) + ")");
    }
    if (!is_stopped_state(state)) {
        process.Kill();
        session.debugger.DeleteTarget(target);
        throw Fail("launch did not reach an initial stop");
    }

    session.target = target;
    session.process = process;
    session.module = module;
    session.modulePath = path;
    session.listener = listener;
    session.launched = true;
    session.breakpoints.clear();

    SBThread thread = select_thread(session.process);
    SBFrame frame = thread.GetFrameAtIndex(0);
    StopLoc loc = locate_frame(frame, session);
    NSMutableDictionary *reply = [NSMutableDictionary dictionary];
    reply[@"state"] = @"ready";
    reply[@"pid"] = @((int64_t)session.process.GetProcessID());
    reply[@"pc"] = hex64(loc.pc);
    reply[@"registers"] = gather_registers(frame);
    reply[@"threads"] = threads_list(session.process, session);
    reply[@"thread"] = @((uint64_t)thread.GetThreadID());
    reply[@"module"] = ns(loc.module_name);
    reply[@"inTarget"] = @(loc.in_target);
    reply[@"path"] = ns(path);
    return reply;
}

// ---------------------------------------------------------------------------
// breakpoint / continue

NSDictionary *handle_breakpoint(Session &session, NSDictionary *request) {
    require_stopped(session, "breakpoint");
    uint64_t address = parse_address(request[@"address"], "address");
    Armed armed = arm_breakpoint(session, address);
    return @{
        @"state": @"set",
        @"address": hex64(address),
        @"locations": @((uint64_t)armed.locations),
        @"breakpointId": @((int64_t)armed.id),
    };
}

std::string trimmed(const char *text) {
    std::string out = text ? text : "";
    while (!out.empty() && (out.back() == '\n' || out.back() == '\r' || out.back() == ' ')) out.pop_back();
    return out;
}

NSDictionary *handle_continue(Session &session, NSDictionary *request) {
    require_stopped(session, "continue");
    // Optional arm-before-continue: {"action":"continue","breakpoint":"0x..."}
    // (also accepts "address").
    id breakpoint_value = request[@"breakpoint"];
    if (!breakpoint_value || breakpoint_value == NSNull.null) breakpoint_value = request[@"address"];
    if (breakpoint_value && breakpoint_value != NSNull.null) {
        if (![breakpoint_value isKindOfClass:NSString.class] ||
            [(NSString *)breakpoint_value length] == 0)
            throw Fail("invalid breakpoint address");
        uint64_t address = parse_address((NSString *)breakpoint_value, "breakpoint address");
        arm_breakpoint(session, address);
    }

    SBError error = session.process.Continue();
    if (!error.Success()) {
        std::string message = error.GetCString() ? error.GetCString() : "continue failed";
        throw Fail(message);
    }
    // With async mode disabled SBProcess::Continue blocks until the next stop.
    // Poll defensively in case the backend returns while still running.
    StateType state = session.process.GetState();
    for (int i = 0; i < 60000 && (state == eStateRunning || state == eStateStepping ||
                                  state == eStateLaunching || state == eStateConnected); ++i) {
        usleep(1000);
        state = session.process.GetState();
    }
    if (state == eStateExited || state == eStateDetached) {
        return @{
            @"state": @"exited",
            @"exitStatus": @((int64_t)session.process.GetExitStatus()),
        };
    }
    if (!is_stopped_state(state)) throw Fail("process did not stop after continue");

    SBThread thread = select_thread(session.process);
    SBFrame frame = thread.GetFrameAtIndex(0);
    StopLoc loc = locate_frame(frame, session);

    NSMutableDictionary *reply = [NSMutableDictionary dictionary];
    reply[@"state"] = @"stopped";
    reply[@"pc"] = hex64(loc.pc);
    reply[@"registers"] = gather_registers(frame);
    reply[@"thread"] = @((uint64_t)thread.GetThreadID());
    reply[@"module"] = ns(loc.module_name);
    reply[@"threads"] = threads_list(session.process, session);
    reply[@"inTarget"] = @(loc.in_target);

    StopReason reason = thread.IsValid() ? thread.GetStopReason() : eStopReasonInvalid;
    if (reason == eStopReasonBreakpoint) {
        break_id_t hit = 0;
        size_t data_count = thread.GetStopReasonDataCount();
        for (size_t i = 0; i + 1 < data_count; i += 2) {
            break_id_t bp_id = (break_id_t)thread.GetStopReasonDataAtIndex((uint32_t)i);
            break_id_t loc_id = (break_id_t)thread.GetStopReasonDataAtIndex((uint32_t)(i + 1));
            // Disable the hit location so re-continuing does not loop; the host
            // re-arms through "breakpoint" or continue.breakpoint.
            SBBreakpoint bp = session.target.FindBreakpointByID(bp_id);
            if (bp.IsValid()) {
                uint32_t count = (uint32_t)bp.GetNumLocations();
                for (uint32_t j = 0; j < count; ++j) {
                    SBBreakpointLocation location = bp.GetLocationAtIndex(j);
                    if (location.GetID() == loc_id) {
                        location.SetEnabled(false);
                        break;
                    }
                }
            }
            if (!hit) hit = bp_id;
        }
        reply[@"reason"] = @"breakpoint";
        if (hit) reply[@"breakpointId"] = @((int64_t)hit);
        bool known = false;
        for (const auto &entry : session.breakpoints) {
            if (entry.second == hit) {
                reply[@"breakpoint"] = hex64(entry.first);
                known = true;
                break;
            }
        }
        if (!known) reply[@"breakpoint"] = reply[@"pc"];
    } else if (reason == eStopReasonSignal || reason == eStopReasonException) {
        reply[@"reason"] = @"signal";
        if (reason == eStopReasonSignal && thread.GetStopReasonDataCount() >= 1) {
            reply[@"signal"] = @((uint64_t)thread.GetStopReasonDataAtIndex(0));
        }
    } else if (reason == eStopReasonExec) {
        reply[@"reason"] = @"entry";
    } else if (reason == eStopReasonPlanComplete || reason == eStopReasonTrace ||
               reason == eStopReasonNone) {
        reply[@"reason"] = @"step";
    } else {
        reply[@"reason"] = @"other";
    }
    if (thread.IsValid()) {
        char description[512];
        size_t length = thread.GetStopDescription(description, sizeof(description));
        if (length > 0) {
            std::string text = trimmed(description);
            if (!text.empty()) reply[@"description"] = ns(text);
        }
    }
    return reply;
}

// ---------------------------------------------------------------------------
// regions (metadata only)

NSDictionary *handle_regions(Session &session) {
    require_stopped(session, "regions");
    std::vector<RegionInfo> regions = collect_regions(session.process);
    NSMutableArray *rows = [NSMutableArray array];
    for (const RegionInfo &region : regions) {
        [rows addObject:@{
            @"start": hex64(region.base),
            @"size": @(region.end - region.base),
            @"perm": ns(perm_string(region)),
            @"name": ns(region.name),
            @"readable": @(region.readable),
            @"writable": @(region.writable),
            @"executable": @(region.executable),
        }];
    }
    return @{@"state": @"regions", @"regions": rows};
}

// ---------------------------------------------------------------------------
// record: single-step the stopped thread and diff watched writable memory

struct Watch {
    uint64_t address = 0;
    std::vector<uint8_t> bytes; // last observed contents
};

void add_covered(std::vector<Interval> &covered, Interval interval) {
    if (interval.end <= interval.start) return;
    covered.push_back(interval);
    std::sort(covered.begin(), covered.end(), [](const Interval &a, const Interval &b) {
        return a.start < b.start;
    });
    std::vector<Interval> merged;
    for (const Interval &item : covered) {
        if (!merged.empty() && item.start <= merged.back().end) {
            merged.back().end = std::max(merged.back().end, item.end);
        } else {
            merged.push_back(item);
        }
    }
    covered.swap(merged);
}

std::vector<Interval> uncovered_parts(const std::vector<Interval> &covered, Interval interval) {
    std::vector<Interval> parts;
    uint64_t cursor = interval.start;
    for (const Interval &item : covered) {
        if (item.end <= cursor) continue;
        if (item.start >= interval.end) break;
        if (item.start > cursor) parts.push_back({cursor, std::min(item.start, interval.end)});
        cursor = std::max(cursor, item.end);
        if (cursor >= interval.end) break;
    }
    if (cursor < interval.end) parts.push_back({cursor, interval.end});
    return parts;
}

bool fully_covered(const std::vector<Interval> &covered, uint64_t start, uint64_t end) {
    if (end <= start) return true;
    uint64_t cursor = start;
    for (const Interval &item : covered) {
        if (item.end <= cursor) continue;
        if (item.start > cursor) return false;
        cursor = std::max(cursor, item.end);
        if (cursor >= end) return true;
    }
    return cursor >= end;
}

// LLDB invalidates its memory cache whenever the process resumes, so each
// single-step stop re-reads watched bytes from debugserver at roughly 60 MB/s.
// Scale the default watch budget with the requested step count so a full
// 2048-step recording spends only a few seconds re-reading memory. An explicit
// "watchBytes" request overrides this.
uint64_t default_watch_bytes(uint64_t steps) {
    constexpr double kThroughput = 60.0 * kMiB; // bytes per second after a step
    constexpr double kReadSeconds = 4.0;
    double raw = kThroughput * kReadSeconds / (double)std::max<uint64_t>(steps, 1);
    uint64_t bytes = (uint64_t)raw;
    bytes &= ~(kPage - 1);
    if (bytes < 256 * 1024) bytes = 256 * 1024;
    if (bytes > kDefaultWatchTotal) bytes = kDefaultWatchTotal;
    return bytes;
}

// Choose watched writable memory at record start:
//   1. stack windows around every thread's rsp,
//   2. writable regions belonging to the target module image,
//   3. other writable regions (smallest first, prefix-clipped to the cap).
// Reads are bounded by `total_cap`; ranges are non-overlapping.
struct WatchSetup {
    std::vector<Watch> watches;
    bool truncated = false;
};

WatchSetup setup_watches(Session &session, uint64_t total_cap, uint64_t region_cap) {
    SBProcess &process = session.process;
    std::vector<RegionInfo> regions = collect_regions(process);
    std::vector<Interval> modules = module_ranges(session);
    std::vector<uint64_t> stack_pointers = thread_stack_pointers(process);

    struct Candidate {
        int priority = 0;
        uint64_t order = 0;
        uint64_t start = 0;
        uint64_t end = 0;
    };
    std::vector<Candidate> candidates;
    uint64_t sequence = 0;
    auto push = [&](int priority, uint64_t start, uint64_t end) {
        if (end > start) candidates.push_back({priority, sequence++, start, end});
    };

    std::vector<bool> is_stack(regions.size(), false);
    for (size_t i = 0; i < regions.size(); ++i) {
        const RegionInfo &region = regions[i];
        if (!region.readable || !region.writable) continue;
        if (looks_like_stack(region)) {
            is_stack[i] = true;
            uint64_t end = std::min(region.end, region.base + region_cap);
            push(0, region.base, end);
            continue;
        }
        bool has_pointer = false;
        for (size_t pointer_index = 0; pointer_index < stack_pointers.size(); ++pointer_index) {
            uint64_t sp = stack_pointers[pointer_index];
            if (sp < region.base || sp >= region.end) continue;
            has_pointer = true;
            uint64_t below = (sp - region.base > kStackBelow) ? sp - kStackBelow : region.base;
            uint64_t start = below & ~(kPage - 1);
            if (start < region.base) start = region.base;
            uint64_t above = (sp < region.end - kStackAbove) ? sp + kStackAbove : region.end;
            uint64_t end = (above + kPage - 1) & ~(kPage - 1);
            if (end < above || end > region.end) end = region.end;
            push(pointer_index == 0 ? 0 : 1, start, end);
        }
        if (has_pointer) is_stack[i] = true;
    }
    // Target module writable regions.
    for (size_t i = 0; i < regions.size(); ++i) {
        const RegionInfo &region = regions[i];
        if (is_stack[i] || !region.readable || !region.writable) continue;
        if (!overlaps_any(modules, region.base, region.end)) continue;
        push(2, region.base, std::min(region.end, region.base + region_cap));
    }
    // Other writable regions, smallest first to cover more distinct regions.
    std::vector<size_t> others;
    for (size_t i = 0; i < regions.size(); ++i) {
        const RegionInfo &region = regions[i];
        if (is_stack[i] || !region.readable || !region.writable) continue;
        if (overlaps_any(modules, region.base, region.end)) continue;
        others.push_back(i);
    }
    std::sort(others.begin(), others.end(), [&](size_t a, size_t b) {
        uint64_t sa = regions[a].end - regions[a].base;
        uint64_t sb = regions[b].end - regions[b].base;
        if (sa != sb) return sa < sb;
        return regions[a].base < regions[b].base;
    });
    for (size_t index : others) {
        const RegionInfo &region = regions[index];
        push(3, region.base, std::min(region.end, region.base + region_cap));
    }
    std::stable_sort(candidates.begin(), candidates.end(), [](const Candidate &a, const Candidate &b) {
        if (a.priority != b.priority) return a.priority < b.priority;
        return a.order < b.order;
    });

    WatchSetup setup;
    std::vector<Interval> covered;
    uint64_t remaining = total_cap;
    for (const Candidate &candidate : candidates) {
        if (remaining == 0) break;
        for (const Interval &part : uncovered_parts(covered, {candidate.start, candidate.end})) {
            if (remaining == 0) break;
            uint64_t want = std::min(part.end - part.start, remaining);
            bool complete = false;
            std::vector<uint8_t> bytes = read_bytes(process, part.start, want, &complete);
            if (bytes.empty()) continue;
            add_covered(covered, {part.start, part.start + bytes.size()});
            remaining -= bytes.size();
            Watch watch;
            watch.address = part.start;
            watch.bytes = std::move(bytes);
            setup.watches.push_back(std::move(watch));
        }
    }
    for (size_t i = 0; i < regions.size(); ++i) {
        const RegionInfo &region = regions[i];
        if (!region.readable || !region.writable) continue;
        if (!fully_covered(covered, region.base, region.end)) setup.truncated = true;
    }
    return setup;
}

// ---------------------------------------------------------------------------
// Instruction-aware write events
//
// The emulator records one memory event per actual store (address, width,
// value). A pure byte diff cannot recover that width (a 64-bit store of 0x20
// over zeroes changes one byte), so for each changed step we decode the
// executed instruction through LLDB's SBInstruction disassembly (AT&T text),
// compute the effective address from the pre-step registers, and report the
// store with its real width. Unknown instructions fall back to the byte diff.

bool starts_with(const std::string &text, const char *prefix) {
    size_t length = std::strlen(prefix);
    return text.size() >= length && text.compare(0, length, prefix) == 0;
}

std::string trim_text(const std::string &text) {
    size_t start = 0, end = text.size();
    while (start < end && (text[start] == ' ' || text[start] == '\t')) ++start;
    while (end > start && (text[end - 1] == ' ' || text[end - 1] == '\t')) --end;
    return text.substr(start, end - start);
}

// Split AT&T operands on commas outside parentheses (SIB uses commas too).
std::vector<std::string> split_operands(const std::string &text) {
    std::vector<std::string> out;
    int depth = 0;
    size_t start = 0;
    for (size_t i = 0; i < text.size(); ++i) {
        char c = text[i];
        if (c == '(') ++depth;
        else if (c == ')') depth = std::max(0, depth - 1);
        else if (c == ',' && depth == 0) {
            out.push_back(trim_text(text.substr(start, i - start)));
            start = i + 1;
        }
    }
    std::string tail = trim_text(text.substr(start));
    if (!tail.empty() || !out.empty()) out.push_back(tail);
    return out;
}

bool parse_integer(const std::string &raw, int64_t &out) {
    std::string s = trim_text(raw);
    if (s.empty()) return false;
    bool negative = false;
    size_t i = 0;
    if (s[0] == '+' || s[0] == '-') {
        negative = s[0] == '-';
        i = 1;
    }
    int base = 10;
    if (i + 1 < s.size() && s[i] == '0' && (s[i + 1] == 'x' || s[i + 1] == 'X')) {
        base = 16;
        i += 2;
    }
    if (i >= s.size()) return false;
    uint64_t value = 0;
    for (; i < s.size(); ++i) {
        char c = s[i];
        uint64_t digit = 0;
        if (c >= '0' && c <= '9') digit = (uint64_t)(c - '0');
        else if (base == 16 && c >= 'a' && c <= 'f') digit = (uint64_t)(c - 'a' + 10);
        else if (base == 16 && c >= 'A' && c <= 'F') digit = (uint64_t)(c - 'A' + 10);
        else return false;
        if (digit >= (uint64_t)base) return false;
        value = value * (uint64_t)base + digit;
    }
    out = negative ? -(int64_t)value : (int64_t)value;
    return true;
}

struct DecodeContext {
    const std::map<std::string, uint64_t> *registers = nullptr; // pre-step values
    uint64_t next_raw_pc = 0; // raw address after this instruction (RIP-relative base)
    bool next_pc_known = false;
};

bool lookup_register(const std::map<std::string, uint64_t> &registers, const std::string &raw, uint64_t &out) {
    std::string name = lower_text(trim_text(raw));
    if (!name.empty() && name[0] == '%') name = name.substr(1);
    if (name == "rip") return false;
    auto found = registers.find(name);
    if (found == registers.end()) return false;
    out = found->second;
    return true;
}

// Parse an AT&T memory operand: "disp(%base,%index,scale)" or an absolute
// address. RIP-relative displacement is relative to the next instruction's
// raw load address, matching the process's watched memory addresses.
bool parse_memory_operand(const std::string &raw, const DecodeContext &ctx, uint64_t &address) {
    std::string text = trim_text(raw);
    if (!text.empty() && text[0] == '*') text = trim_text(text.substr(1));
    size_t colon = text.find(':');
    if (colon != std::string::npos) text = trim_text(text.substr(colon + 1));
    if (text.empty()) return false;
    size_t open = text.find('(');
    if (open == std::string::npos) {
        int64_t absolute = 0;
        if (!parse_integer(text, absolute)) return false;
        address = (uint64_t)absolute;
        return true;
    }
    size_t close = text.find(')', open);
    if (close == std::string::npos) return false;
    std::string displacement_text = trim_text(text.substr(0, open));
    int64_t displacement = 0;
    if (!displacement_text.empty() && !parse_integer(displacement_text, displacement)) return false;
    std::vector<std::string> inner = split_operands(text.substr(open + 1, close - open - 1));
    std::string base_name = inner.size() > 0 ? inner[0] : "";
    std::string index_name = inner.size() > 1 ? inner[1] : "";
    int64_t scale = 1;
    if (inner.size() > 2 && !trim_text(inner[2]).empty()) {
        if (!parse_integer(inner[2], scale) || scale <= 0) return false;
    }
    bool rip_relative = false;
    uint64_t base_value = 0, index_value = 0;
    if (!base_name.empty()) {
        std::string name = lower_text(trim_text(base_name));
        if (name == "%rip" || name == "rip") {
            rip_relative = true;
        } else if (!lookup_register(*ctx.registers, base_name, base_value)) {
            return false;
        }
    }
    if (!index_name.empty()) {
        std::string name = lower_text(trim_text(index_name));
        if (name != "%riz" && name != "%eiz" && name != "riz") {
            if (!lookup_register(*ctx.registers, index_name, index_value)) return false;
        }
    }
    if (rip_relative) {
        if (!ctx.next_pc_known) return false;
        address = ctx.next_raw_pc + (uint64_t)displacement;
    } else {
        address = base_value + (uint64_t)displacement + index_value * (uint64_t)scale;
    }
    return true;
}

bool operand_is_memory(const std::string &operand) {
    if (operand.find('(') != std::string::npos) return true;
    if (operand.empty() || operand[0] == '$' || operand[0] == '%' || operand[0] == '*') return false;
    return (operand[0] >= '0' && operand[0] <= '9') || operand[0] == '-';
}

int mnemonic_width(const std::string &mnemonic) {
    if (mnemonic.empty()) return 0;
    switch (mnemonic.back()) {
        case 'b': return 1;
        case 'w': return 2;
        case 'l': return 4;
        case 'q': return 8;
        default: return 0;
    }
}

struct PredictedWrite {
    uint64_t address = 0;
    uint64_t size = 0;
};

struct WritePrediction {
    std::vector<PredictedWrite> writes;
    bool handled = false; // true when the memory-write behaviour is understood
};

WritePrediction predict_writes(SBInstruction insn, bool has_insn, SBTarget target,
                               const DecodeContext &ctx, const std::map<std::string, uint64_t> &pre) {
    WritePrediction result;
    if (!has_insn) return result;
    const char *mnemonic_raw = insn.GetMnemonic(target);
    const char *operands_raw = insn.GetOperands(target);
    std::string full = lower_text(trim_text(mnemonic_raw ? mnemonic_raw : ""));
    std::string operand_text = trim_text(operands_raw ? operands_raw : "");
    if (full.empty()) return result;
    std::vector<std::string> tokens;
    {
        size_t start = 0;
        while (start < full.size()) {
            size_t stop = full.find(' ', start);
            if (stop == std::string::npos) stop = full.size();
            std::string token = full.substr(start, stop - start);
            if (!token.empty()) tokens.push_back(token);
            start = stop + 1;
        }
    }
    if (tokens.empty()) return result;
    bool repeated = false;
    for (size_t i = 0; i + 1 < tokens.size(); ++i) {
        if (starts_with(tokens[i], "rep") || tokens[i] == "lock" || tokens[i] == "repne" ||
            tokens[i] == "repe" || tokens[i] == "bnd" || tokens[i] == "notrack" || tokens[i] == "data16") {
            if (starts_with(tokens[i], "rep")) repeated = true;
        }
    }
    std::string mnemonic = tokens.back();
    std::vector<std::string> operands = split_operands(operand_text);
    auto push_range = [&](uint64_t address, uint64_t size) {
        result.writes.push_back({address, size});
        result.handled = true;
    };
    auto parse_last_memory = [&](uint64_t &address) -> bool {
        if (operands.empty()) return false;
        return parse_memory_operand(operands.back(), ctx, address);
    };
    auto parse_any_memory = [&](uint64_t &address) -> bool {
        for (const std::string &op : operands) {
            if (operand_is_memory(op) && parse_memory_operand(op, ctx, address)) return true;
        }
        return false;
    };

    // Control flow: branches and returns do not write memory (ret pops only).
    if (starts_with(mnemonic, "j") || starts_with(mnemonic, "loop") || mnemonic == "xbegin" ||
        mnemonic == "ret" || mnemonic == "retq" || mnemonic == "retl" || mnemonic == "retw" ||
        starts_with(mnemonic, "retf")) {
        result.handled = true;
        return result;
    }
    if (starts_with(mnemonic, "call")) {
        uint64_t rsp = 0;
        if (lookup_register(pre, "%rsp", rsp) && rsp >= 8) {
            if (!repeated) push_range(rsp - 8, 8);
        }
        return result;
    }
    if (starts_with(mnemonic, "push")) {
        uint64_t rsp = 0;
        if (lookup_register(pre, "%rsp", rsp) && rsp >= 8) {
            if (!repeated) push_range(rsp - 8, 8);
        }
        return result;
    }
    if (starts_with(mnemonic, "pop")) {
        if (!operands.empty() && operand_is_memory(operands.back())) {
            uint64_t address = 0;
            int width = mnemonic_width(mnemonic);
            if (width == 0) width = 8;
            if (parse_memory_operand(operands.back(), ctx, address)) push_range(address, (uint64_t)width);
        } else {
            result.handled = true;
        }
        return result;
    }
    if (starts_with(mnemonic, "leave") || starts_with(mnemonic, "lea") ||
        starts_with(mnemonic, "nop") || mnemonic == "ud2" || mnemonic == "int3" || mnemonic == "hlt" ||
        mnemonic == "syscall" || mnemonic == "sysenter" || mnemonic == "cpuid" || mnemonic == "rdtsc" ||
        mnemonic == "endbr64" || starts_with(mnemonic, "prefetch") || starts_with(mnemonic, "clflush")) {
        result.handled = true;
        return result;
    }
    // String instructions have implicit memory operands.
    if (operands.empty() && (starts_with(mnemonic, "movs") || starts_with(mnemonic, "stos") ||
                             starts_with(mnemonic, "lods") || starts_with(mnemonic, "scas") ||
                             starts_with(mnemonic, "cmps"))) {
        if (starts_with(mnemonic, "movs") || starts_with(mnemonic, "stos")) {
            int width = mnemonic_width(mnemonic);
            uint64_t rdi = 0;
            if (width > 0 && !repeated && lookup_register(pre, "%rdi", rdi)) push_range(rdi, (uint64_t)width);
        } else {
            result.handled = true;
        }
        return result;
    }
    if (starts_with(mnemonic, "set")) {
        if (!operands.empty() && operand_is_memory(operands.back())) {
            uint64_t address = 0;
            if (parse_memory_operand(operands.back(), ctx, address)) push_range(address, 1);
        } else {
            result.handled = true;
        }
        return result;
    }
    if (starts_with(mnemonic, "cmp") && !starts_with(mnemonic, "cmpxchg")) {
        result.handled = true;
        return result;
    }
    if (starts_with(mnemonic, "test") || starts_with(mnemonic, "imul") || starts_with(mnemonic, "mul") ||
        starts_with(mnemonic, "idiv") || starts_with(mnemonic, "div") || starts_with(mnemonic, "comis") ||
        starts_with(mnemonic, "ucomis") || starts_with(mnemonic, "vcomis") || starts_with(mnemonic, "vucomis")) {
        result.handled = true;
        return result;
    }
    if (starts_with(mnemonic, "bt") && !starts_with(mnemonic, "bts") && !starts_with(mnemonic, "btr") &&
        !starts_with(mnemonic, "btc")) {
        result.handled = true;
        return result;
    }
    // SIMD / x87 moves whose width is encoded in the mnemonic.
    if (starts_with(mnemonic, "mov") && !operands.empty() && operand_is_memory(operands.back())) {
        uint64_t address = 0;
        int width = 0;
        if (mnemonic == "movaps" || mnemonic == "movups" || mnemonic == "movapd" || mnemonic == "movupd" ||
            mnemonic == "movdqa" || mnemonic == "movdqu" || mnemonic == "movntdq" || mnemonic == "movntps" ||
            mnemonic == "movntpd" || mnemonic == "vmovaps" || mnemonic == "vmovups" || mnemonic == "vmovapd" ||
            mnemonic == "vmovupd" || mnemonic == "vmovdqa" || mnemonic == "vmovdqu") {
            width = 16;
        } else if (mnemonic == "movss" || mnemonic == "vmovss") {
            width = 4;
        } else if (mnemonic == "movsd" || mnemonic == "vmovsd") {
            width = 8;
        } else if (mnemonic == "movd") {
            width = 4;
        } else if (mnemonic == "movq") {
            width = 8;
        } else if (mnemonic == "movlps" || mnemonic == "movlpd" || mnemonic == "movhps" ||
                   mnemonic == "movhpd" || mnemonic == "movntq" || mnemonic == "movddup") {
            width = 8;
        } else if (mnemonic == "movnti" || mnemonic == "movbe") {
            width = mnemonic_width(mnemonic);
        }
        if (width > 0 && parse_memory_operand(operands.back(), ctx, address)) {
            push_range(address, (uint64_t)width);
            return result;
        }
    }
    // Branches and other no-memory instructions with no explicit operands.
    if (operands.empty()) {
        result.handled = true;
        return result;
    }
    // Any instruction whose destination (last AT&T operand) is a register
    // cannot write memory through an explicit operand.
    if (!operand_is_memory(operands.back())) {
        result.handled = true;
        return result;
    }
    // Writing integer instructions with an explicit memory destination.
    static const char *kWriters[] = {
        "mov", "add", "sub", "adc", "sbb", "and", "or", "xor", "shl", "shr", "sar", "sal",
        "rol", "ror", "rcl", "rcr", "inc", "dec", "neg", "not", "xadd", "xchg", "cmpxchg",
        "bts", "btr", "btc", "shld", "shrd"
    };
    bool writer = false;
    for (const char *prefix : kWriters) {
        if (starts_with(mnemonic, prefix)) {
            writer = true;
            break;
        }
    }
    if (!writer) return result; // leave unknown instructions to the byte diff
    int width = mnemonic_width(mnemonic);
    if (width == 0) return result;
    uint64_t address = 0;
    if (starts_with(mnemonic, "xchg")) {
        if (!parse_any_memory(address)) return result;
    } else if (!parse_memory_operand(operands.back(), ctx, address)) {
        return result;
    }
    push_range(address, (uint64_t)width);
    return result;
}

// Byte-diff fallback: changed runs outside predicted writes, split into <=8
// byte changes with little-endian integer values.
bool byte_covered(const std::vector<Interval> &covered, uint64_t address) {
    for (const Interval &range : covered) {
        if (address >= range.start && address < range.end) return true;
    }
    return false;
}

void emit_diff(const Watch &watch, const std::vector<uint8_t> &now,
               const std::vector<Interval> &covered, NSMutableArray *changes) {
    size_t count = std::min(watch.bytes.size(), now.size());
    size_t i = 0;
    while (i < count) {
        uint64_t address = watch.address + i;
        if (watch.bytes[i] == now[i] || byte_covered(covered, address)) {
            ++i;
            continue;
        }
        size_t j = i;
        while (j < count && watch.bytes[j] != now[j] &&
               !byte_covered(covered, watch.address + j)) {
            ++j;
        }
        size_t pos = i;
        while (pos < j) {
            size_t length = std::min<size_t>(8, j - pos);
            uint64_t value = 0;
            for (size_t k = 0; k < length; ++k) {
                value |= (uint64_t)now[pos + k] << (8 * k);
            }
            [changes addObject:@{
                @"op": @"write",
                @"address": hex64(watch.address + pos),
                @"size": @((uint64_t)length),
                @"value": hex64(value),
            }];
            pos += length;
        }
        i = j;
    }
}

// File-address range of the function containing a frame, from LLDB's symbol
// or function record (also synthesized from LC_FUNCTION_STARTS when stripped).
struct FunctionBounds {
    bool valid = false;
    uint64_t start = 0;
    uint64_t end = 0;
};

FunctionBounds function_bounds(SBFrame frame) {
    FunctionBounds bounds;
    auto range_of = [&](SBAddress start_address, SBAddress end_address) {
        if (!start_address.IsValid() || !end_address.IsValid()) return false;
        uint64_t start = start_address.GetFileAddress();
        uint64_t end = end_address.GetFileAddress();
        if (start == LLDB_INVALID_ADDRESS || end == LLDB_INVALID_ADDRESS || end <= start) return false;
        bounds.valid = true;
        bounds.start = start;
        bounds.end = end;
        return true;
    };
    SBSymbol symbol = frame.GetSymbol();
    if (symbol.IsValid() && range_of(symbol.GetStartAddress(), symbol.GetEndAddress())) return bounds;
    SBFunction function = frame.GetFunction();
    if (function.IsValid()) range_of(function.GetStartAddress(), function.GetEndAddress());
    return bounds;
}

NSDictionary *handle_record(Session &session, NSDictionary *request) {
    require_stopped(session, "record");
    uint64_t limit = kMaxSteps;
    id steps_value = request[@"steps"];
    if (steps_value && steps_value != NSNull.null) {
        if (![steps_value isKindOfClass:NSNumber.class]) throw Fail("steps must be a number");
        double requested = [(NSNumber *)steps_value doubleValue];
        if (!(requested >= 1) || requested > (double)kMaxSteps)
            throw Fail("steps must be between 1 and 2048");
        limit = (uint64_t)requested;
    }
    SnapshotCap snapshot_limits;
    snapshot_limits.max_region = option_limit(request, @"maxRegion", kDefaultRegionCap, kMaxRegionCap);
    snapshot_limits.max_total = option_limit(request, @"maxTotal", kDefaultTotalCap, kMaxTotalCap);
    uint64_t watch_total = option_limit(request, @"watchBytes", default_watch_bytes(limit), kMaxWatchTotal);
    uint64_t watch_region = option_limit(request, @"watchRegion", kWatchRegionCap, kMaxWatchTotal);
    if (watch_region > watch_total) watch_region = watch_total;

    SBThread thread = select_thread(session.process);
    if (!thread.IsValid()) throw Fail("no stopped thread");
    SBFrame start_frame = thread.GetFrameAtIndex(0);
    if (!start_frame.IsValid()) throw Fail("no frame at stop");
    StopLoc start_loc = locate_frame(start_frame, session);
    std::map<std::string, uint64_t> start_values = gather_register_values(start_frame);
    NSMutableDictionary *start_regs = registers_json(start_values);
    FunctionBounds bounds = function_bounds(start_frame);
    uint64_t caller_raw = 0;
    {
        SBFrame caller = thread.GetFrameAtIndex(1);
        if (caller.IsValid()) caller_raw = (uint64_t)caller.GetPC();
    }
    NSMutableDictionary *snapshot = capture_snapshot(session, snapshot_limits);

    WatchSetup watch_setup = setup_watches(session, watch_total, watch_region);
    NSMutableArray *watched_rows = [NSMutableArray array];
    for (const Watch &watch : watch_setup.watches) {
        [watched_rows addObject:@{
            @"start": hex64(watch.address),
            @"size": @((uint64_t)watch.bytes.size()),
        }];
    }

    NSMutableArray *step_rows = [NSMutableArray array];
    NSString *stop_reason = @"limit";
    int exit_status = 0;
    std::map<std::string, uint64_t> previous_values = start_values;
    for (uint64_t step = 0; step < limit; ++step) {
        SBFrame frame = thread.GetFrameAtIndex(0);
        if (!frame.IsValid()) {
            stop_reason = @"fault";
            break;
        }
        StopLoc from = locate_frame(frame, session);
        uint64_t from_raw = (uint64_t)frame.GetPC();
        SBAddress from_address = frame.GetPCAddress();
        // Disassemble the instruction once: control-flow kind decides whether
        // the step enters a callee, and operand text drives write events.
        SBInstruction from_insn;
        bool has_insn = false;
        {
            SBInstructionList list = session.target.ReadInstructions(from_address, 1);
            if (list.IsValid() && list.GetSize() > 0) {
                from_insn = list.GetInstructionAtIndex(0);
                has_insn = from_insn.IsValid();
            }
        }
        InstructionControlFlowKind flow = has_insn ? from_insn.GetControlFlowKind(session.target)
                                                   : eInstructionControlFlowKindUnknown;
        bool from_is_call = flow == eInstructionControlFlowKindCall ||
                            flow == eInstructionControlFlowKindFarCall;
        // Stop before a call (the emulator does not execute calls either);
        // when the recording starts on a call, step it once so at least one
        // step is reported.
        if (from_is_call && step_rows.count > 0) {
            stop_reason = @"call";
            break;
        }
        // SBThread::StepInstruction executes exactly one instruction on the
        // stopped thread and blocks until the single-step stop arrives.
        SBError error;
        thread.StepInstruction(false, error);
        StateType state = session.process.GetState();
        if (state == eStateExited || state == eStateDetached) {
            stop_reason = @"exit";
            exit_status = session.process.GetExitStatus();
            break;
        }
        if (!error.Success() || !is_stopped_state(state)) {
            stop_reason = @"fault";
            break;
        }
        SBFrame after_frame = thread.GetFrameAtIndex(0);
        if (!after_frame.IsValid()) {
            thread = select_thread(session.process);
            after_frame = thread.IsValid() ? thread.GetFrameAtIndex(0) : SBFrame();
        }
        if (!after_frame.IsValid()) {
            stop_reason = @"fault";
            break;
        }
        StopLoc to = locate_frame(after_frame, session);

        // Re-read each watched range. Only decode the instruction when memory
        // actually changed; unchanged stores need no event.
        std::vector<std::vector<uint8_t>> now_buffers(watch_setup.watches.size());
        std::vector<bool> fresh(watch_setup.watches.size(), false);
        bool any_change = false;
        for (size_t i = 0; i < watch_setup.watches.size(); ++i) {
            Watch &watch = watch_setup.watches[i];
            bool complete = false;
            std::vector<uint8_t> now = read_bytes(session.process, watch.address,
                                                   watch.bytes.size(), &complete);
            if (now.size() != watch.bytes.size()) continue; // short read: skip this step
            fresh[i] = true;
            now_buffers[i] = std::move(now);
            if (!any_change && std::memcmp(watch.bytes.data(), now_buffers[i].data(),
                                           watch.bytes.size()) != 0) {
                any_change = true;
            }
        }
        NSMutableArray *changes = [NSMutableArray array];
        if (any_change) {
            DecodeContext context;
            context.registers = &previous_values;
            context.next_raw_pc = from_raw + (has_insn ? from_insn.GetByteSize() : 0);
            context.next_pc_known = has_insn;
            WritePrediction prediction = predict_writes(from_insn, has_insn, session.target,
                                                        context, previous_values);
            for (size_t i = 0; i < watch_setup.watches.size(); ++i) {
                if (!fresh[i]) continue;
                Watch &watch = watch_setup.watches[i];
                const std::vector<uint8_t> &now = now_buffers[i];
                std::vector<Interval> covered;
                uint64_t watch_start = watch.address;
                uint64_t watch_end = watch.address + watch.bytes.size();
                for (const PredictedWrite &write : prediction.writes) {
                    if (write.size == 0 || write.address < watch_start ||
                        write.address + write.size > watch_end) {
                        continue;
                    }
                    size_t offset = (size_t)(write.address - watch_start);
                    bool changed = false;
                    for (size_t k = 0; k < write.size; ++k) {
                        if (watch.bytes[offset + k] != now[offset + k]) {
                            changed = true;
                            break;
                        }
                    }
                    if (write.size <= 8 && changed) {
                        uint64_t value = 0;
                        for (size_t k = 0; k < write.size; ++k) {
                            value |= (uint64_t)now[offset + k] << (8 * k);
                        }
                        [changes addObject:@{
                            @"op": @"write",
                            @"address": hex64(write.address),
                            @"size": @(write.size),
                            @"value": hex64(value),
                        }];
                    }
                    covered.push_back({write.address, write.address + write.size});
                }
                emit_diff(watch, now, covered, changes);
            }
        }
        for (size_t i = 0; i < watch_setup.watches.size(); ++i) {
            if (fresh[i]) watch_setup.watches[i].bytes.swap(now_buffers[i]);
        }

        std::map<std::string, uint64_t> after_values = gather_register_values(after_frame);
        NSMutableDictionary *row = [NSMutableDictionary dictionary];
        row[@"pc"] = hex64(from.pc);
        row[@"next"] = hex64(to.pc);
        row[@"registers"] = registers_json(after_values);
        row[@"changes"] = changes;
        [step_rows addObject:row];
        previous_values = after_values;

        // Stop after the instruction leaves the initial function: the ret
        // itself is recorded, matching a replay that executes to the return.
        bool left = bounds.valid ? !(to.in_target && to.pc >= bounds.start && to.pc < bounds.end)
                                 : !to.in_target;
        if (!bounds.valid && caller_raw != 0 && (uint64_t)after_frame.GetPC() == caller_raw) left = true;
        if (left) {
            if (from_is_call) stop_reason = @"call";
            else if (flow == eInstructionControlFlowKindReturn ||
                     flow == eInstructionControlFlowKindFarReturn) stop_reason = @"returned";
            else stop_reason = @"exit"; // jump or fallthrough left the function
            break;
        }
    }

    NSMutableDictionary *reply = [NSMutableDictionary dictionaryWithDictionary:snapshot];
    reply[@"state"] = @"recorded";
    reply[@"pc"] = hex64(start_loc.pc);
    reply[@"registers"] = start_regs;
    reply[@"steps"] = step_rows;
    reply[@"stopReason"] = stop_reason;
    reply[@"watched"] = watched_rows;
    reply[@"watchTruncated"] = @(watch_setup.truncated);
    if ([stop_reason isEqualToString:@"exit"]) reply[@"exitStatus"] = @((int64_t)exit_status);
    return reply;
}

} // namespace

int main(int argc, char **argv) {
    @autoreleasepool {
        (void)argc;
        (void)argv;
        SBDebugger::Initialize();
        SBDebugger debugger = SBDebugger::Create(false);
        debugger.SetAsync(false); // synchronous Launch/Continue/StepInstruction
        debugger.SkipLLDBInitFiles(true);
        debugger.SkipAppInitFiles(true);
        // Keep stdout exclusively for protocol replies; send LLDB diagnostics
        // to stderr and detach its input from the request stream.
        FILE *dev_null_in = fopen("/dev/null", "r");
        if (dev_null_in) debugger.SetInputFileHandle(dev_null_in, false);
        debugger.SetOutputFileHandle(stderr, false);
        debugger.SetErrorFileHandle(stderr, false);

        Session session;
        session.debugger = debugger;
        bool done = false;
        while (!done) {
            @autoreleasepool {
                NSDictionary *request = nil;
                try {
                    bool eof = false;
                    request = receive(&eof);
                    if (eof) {
                        done = true;
                    } else {
                        NSString *action = request[@"action"];
                        if (![action isKindOfClass:NSString.class]) throw Fail("missing action");
                        if ([action isEqualToString:@"launch"]) {
                            send(handle_launch(session, request));
                        } else if ([action isEqualToString:@"breakpoint"]) {
                            send(handle_breakpoint(session, request));
                        } else if ([action isEqualToString:@"continue"]) {
                            send(handle_continue(session, request));
                        } else if ([action isEqualToString:@"snapshot"]) {
                            require_stopped(session, "snapshot");
                            SnapshotCap limits;
                            limits.max_region = option_limit(request, @"maxRegion", kDefaultRegionCap, kMaxRegionCap);
                            limits.max_total = option_limit(request, @"maxTotal", kDefaultTotalCap, kMaxTotalCap);
                            send(capture_snapshot(session, limits));
                        } else if ([action isEqualToString:@"record"]) {
                            send(handle_record(session, request));
                        } else if ([action isEqualToString:@"regions"]) {
                            send(handle_regions(session));
                        } else if ([action isEqualToString:@"stop"]) {
                            teardown(session);
                            send(@{@"state": @"exited"});
                            done = true;
                        } else {
                            throw Fail("unknown action");
                        }
                    }
                } catch (const std::exception &error) {
                    const char *text = error.what();
                    send(@{@"error": ns(text ? text : "error")});
                }
            }
        }
        teardown(session);
        SBDebugger::Destroy(debugger);
        if (dev_null_in) fclose(dev_null_in);
        SBDebugger::Terminate();
    }
    return 0;
}
