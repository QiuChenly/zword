//! macOS x86_64 SysV integer functions. Each invocation owns all its guest memory.
mod path;
use crate::protocol::{
    Changed, Checkpoint, Gap, MappedRegion, Memory, Registers, Run, Snapshot, SnapshotOutcome,
    Step, Trace,
};
use iced_x86::{Decoder, DecoderOptions, FlowControl, Formatter, IntelFormatter, Mnemonic};
use std::{
    collections::{BTreeMap, BTreeSet},
    time::{Duration, Instant},
};
use unicorn_engine::{Arch, HookType, MemType, Mode, Prot, RegisterX86 as R, Unicorn, uc_error};

const STACK: u64 = 0x7000_0000_0000;
const SP: u64 = STACK + 0x8000 - 8;
const BUFFER: u64 = STACK + 0x20000;
const EXIT: u64 = STACK + 0x40000;
/// Manual mode's private ranges (stack, buffer, exit) lie inside this window;
/// a decoded page that overlaps it is rejected, as the original format did.
const MANUAL_WINDOW: (u64, u64) = (STACK - PAGE, EXIT + PAGE);
/// Snapshot mode's return trampoline is one private page, apart from any
/// plausible recorded mapping. Manual state, the trampoline and the decoded
/// function's pages are reserved: a recorded region that overlaps them is
/// reported as a conflict and never mapped over them.
const SNAP_TRAMPOLINE: u64 = 0x7000_ffff_8000;
const SNAP_EXIT: u64 = 0x7000_ffff_f000;
/// Pages the emulator may add on demand for accesses the snapshot cannot
/// answer. They are reported in `gaps`.
const MAX_LATE_PAGES: usize = 64;
/// Bound on distinct pages one snapshot may occupy.
const MAX_SNAPSHOT_PAGES: usize = 16384;
/// Memory events reported per step. Further accesses still execute and show
/// up in `snapshot.diffs`.
const EVENTS_PER_STEP: usize = 64;
const PAGE: u64 = 4096;
const REGS: [(R, &str); 17] = [
    (R::RDI, "rdi"),
    (R::RSI, "rsi"),
    (R::RDX, "rdx"),
    (R::RCX, "rcx"),
    (R::R8, "r8"),
    (R::R9, "r9"),
    (R::RAX, "rax"),
    (R::RBX, "rbx"),
    (R::RSP, "rsp"),
    (R::RBP, "rbp"),
    (R::R10, "r10"),
    (R::R11, "r11"),
    (R::R12, "r12"),
    (R::R13, "r13"),
    (R::R14, "r14"),
    (R::R15, "r15"),
    (R::EFLAGS, "rflags"),
];
#[derive(Clone, Copy, PartialEq)]
enum Action {
    Execute,
    Return,
    Call,
    Block,
}
struct Op {
    decoded: iced_x86::Instruction,
    bytes: Vec<u8>,
    text: String,
    action: Action,
}
pub struct Program {
    ops: BTreeMap<u64, Op>,
    pages: BTreeSet<u64>,
}
fn error(e: uc_error) -> String {
    format!("Unicorn 初始化或读取失败 · {e:?}")
}
fn hex(n: u64) -> String {
    format!("{n:#x}")
}
fn unhex(s: &str) -> Option<u64> {
    let digits = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X"))?;
    if digits.is_empty() || digits.len() > 16 || !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    u64::from_str_radix(digits, 16).ok()
}
fn unhex_bytes(s: &str, limit: usize) -> Option<Vec<u8>> {
    if s.len() % 2 != 0 || !s.is_ascii() || s.len() / 2 > limit {
        return None;
    }
    (0..s.len())
        .step_by(2)
        .map(|n| u8::from_str_radix(&s[n..n + 2], 16).ok())
        .collect()
}
fn snapshot(uc: &Unicorn<Vec<Memory>>) -> Result<[u64; 17], String> {
    let mut values = [0; 17];
    for (dest, (reg, _)) in values.iter_mut().zip(REGS) {
        *dest = uc.reg_read(reg).map_err(error)?;
    }
    Ok(values)
}
fn changed(now: &[u64; 17], before: Option<&[u64; 17]>) -> Registers {
    REGS.iter()
        .enumerate()
        .filter(|(i, _)| before.is_none_or(|v| v[*i] != now[*i]))
        .map(|(i, (_, name))| (name.to_string(), hex(now[i])))
        .collect()
}
fn classify(i: &iced_x86::Instruction) -> Action {
    use Mnemonic::*;
    // Clang pads loop heads with CS-prefixed multi-byte NOPs. Their encoded
    // addressing form performs no memory access. Keep real segment loads blocked.
    if i.has_rep_prefix()
        || i.has_repne_prefix()
        || i.has_lock_prefix()
        || (i.has_segment_prefix() && i.mnemonic() != Nop)
    {
        return Action::Block;
    }
    match i.flow_control() {
        FlowControl::Call | FlowControl::IndirectCall if i.mnemonic() == Call => Action::Call,
        FlowControl::Return if i.mnemonic() == Ret && i.op_count() == 0 => Action::Return,
        FlowControl::ConditionalBranch | FlowControl::UnconditionalBranch => Action::Execute,
        FlowControl::Next
            if matches!(
                i.mnemonic(),
                Mov | Movsx
                    | Movsxd
                    | Movzx
                    | Lea
                    | Add
                    | Sub
                    | Adc
                    | Sbb
                    | And
                    | Or
                    | Xor
                    | Not
                    | Neg
                    | Inc
                    | Dec
                    | Shl
                    | Shr
                    | Sar
                    | Rol
                    | Ror
                    | Rcl
                    | Rcr
                    | Cmp
                    | Test
                    | Imul
                    | Mul
                    | Div
                    | Idiv
                    | Cdqe
                    | Cwde
                    | Cdq
                    | Cqo
                    | Bswap
                    | Push
                    | Pop
                    | Leave
                    | Nop
                    | Xchg
                    | Cmove
                    | Cmovne
                    | Cmova
                    | Cmovae
                    | Cmovb
                    | Cmovbe
                    | Cmovg
                    | Cmovge
                    | Cmovl
                    | Cmovle
                    | Sete
                    | Setne
                    | Seta
                    | Setae
                    | Setb
                    | Setbe
                    | Setg
                    | Setge
                    | Setl
                    | Setle
            ) =>
        {
            for n in 0..i.op_count() {
                if i.op_kind(n) == iced_x86::OpKind::Register && !i.op_register(n).is_gpr() {
                    return Action::Block;
                }
            }
            Action::Execute
        }
        _ => Action::Block,
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Stop {
    Limit,
    Timeout,
    External,
    Call,
    Unsupported,
    Fault,
    Returned,
}
impl Stop {
    fn name(self) -> &'static str {
        match self {
            Self::Limit => "limit",
            Self::Timeout => "timeout",
            Self::External => "external",
            Self::Call => "call",
            Self::Unsupported => "unsupported",
            Self::Fault => "fault",
            Self::Returned => "returned",
        }
    }
}

/// Page permissions as recorded: r, w, x in that order.
#[derive(Clone, Copy, PartialEq, Default, Debug)]
struct Perm {
    read: bool,
    write: bool,
    exec: bool,
}
impl Perm {
    fn parse(perm: &str) -> Result<Self, String> {
        if perm.len() != 3
            || !perm.is_ascii()
            || !perm.bytes().zip(*b"rwx").all(|(c, want)| c == want || c == b'-')
        {
            return Err("内存区域权限无效".into());
        }
        Ok(Self {
            read: perm.starts_with('r'),
            write: perm.as_bytes()[1] == b'w',
            exec: perm.ends_with('x'),
        })
    }
    fn union(self, other: Self) -> Self {
        Self {
            read: self.read || other.read,
            write: self.write || other.write,
            exec: self.exec || other.exec,
        }
    }
    fn prot(self) -> Prot {
        let mut p = Prot::NONE;
        if self.read {
            p = p | Prot::READ;
        }
        if self.write {
            p = p | Prot::WRITE;
        }
        if self.exec {
            p = p | Prot::EXEC;
        }
        p
    }
}

fn parse_registers(snapshot: &Snapshot) -> Result<[u64; 17], String> {
    let mut values = [0; 17];
    for (dest, (_, name)) in values.iter_mut().zip(REGS) {
        *dest = snapshot
            .registers
            .get(name)
            .and_then(|s| unhex(s.trim()))
            .ok_or("快照寄存器不完整或格式无效")?;
    }
    // The recorder also reports the live instruction pointer (`rip`). The
    // replay starts at `pc`, which is the same stop in file addresses, so
    // `rip` is accepted and not loaded. Any other extra name is rejected.
    let extra: Vec<&String> = snapshot
        .registers
        .keys()
        .filter(|k| !REGS.iter().any(|(_, name)| name == *k) && *k != "rip")
        .collect();
    if !extra.is_empty() {
        return Err("快照包含未知寄存器名".into());
    }
    if let Some(rip) = snapshot.registers.get("rip").and_then(|s| unhex(s.trim()))
        && rip != snapshot.pc.wrapping_add(snapshot.slide)
    {
        // `rip - pc` is the slide the host derived; it must agree with `rip`.
        return Err("快照指令指针与地址偏移不一致".into());
    }
    Ok(values)
}

fn flags_ok(flags: u64) -> bool {
    // CF PF AF ZF SF (no direction, interrupt flag or IOPL: arithmetic only).
    flags & !0x8d5 == 0
}

/// The decoded program's file bytes: one packed byte per address of the
/// instruction span, valid only when every instruction lies on a fixed
/// stride in order without gaps.
struct Base {
    lo: u64,
    hi: u64,
    bytes: Vec<u8>,
    valid: bool,
}
impl Base {
    fn read(&self, addr: u64, size: usize) -> Option<&[u8]> {
        let end = addr.checked_add(size as u64)?;
        if !self.valid || addr < self.lo || end > self.hi {
            return None;
        }
        let off = usize::try_from(addr - self.lo).ok()?;
        self.bytes.get(off..off + size)
    }
}

/// Why the emulator could not carry out a write.
#[derive(Clone, Copy, PartialEq, Debug)]
enum GapReason {
    /// The write covers bytes the snapshot did not record.
    Truncated,
    /// The write covers bytes that are the decoded function's file code.
    Code,
    /// The write covers bytes the recording says are read-only.
    ReadOnly,
}
impl GapReason {
    fn name(self) -> &'static str {
        match self {
            Self::Truncated => "truncated",
            Self::Code => "file-code",
            Self::ReadOnly => "read-only",
        }
    }
}

/// How a snapshot step ended.
#[derive(Clone, Copy, PartialEq)]
enum Refusal {
    /// The instruction ran to completion.
    Done,
    /// An access needed a page no recorded bytes cover; the page was mapped
    /// with `prot` (inside a recorded region) or all permissions (outside
    /// any known region) and the instruction is retried from its start.
    Added { page: u64, prot: Prot, known: bool },
    /// The instruction would write memory it may not change.
    Refused(GapReason, u64),
    /// The access faults and the emulator has no page to add.
    Fault,
}

/// State the snapshot replay's Unicorn callbacks share with `Program::replay`.
struct Env {
    /// Recorded bytes of all regions, for the post-run diff.
    before: Vec<(u64, u64, Vec<u8>)>,
    /// Pages mapped in the emulator and their permissions.
    pages: BTreeMap<u64, Perm>,
    /// Accepted readable regions (runtime ranges): bytes beyond their
    /// recorded prefix may be mapped on demand with the recorded permission.
    known: Vec<(u64, u64, Perm)>,
    /// Ranges a write may not change: unrecorded tails and file code.
    protected: Vec<(u64, u64, GapReason)>,
    /// Ranges of unreadable or conflicting regions: never mapped.
    blocked: Vec<(u64, u64)>,
    /// Bound on the per-step event list.
    events: usize,
    late: usize,
    refusal: Refusal,
    /// Where the refused write started.
    fault: u64,
    /// Reads of unrecorded (truncated) snapshot bytes observed in the
    /// current step, reported in `gaps` after the step.
    read_gaps: Vec<(u64, u64)>,
}

fn overlaps(ranges: &[(u64, u64)], a: u64, b: u64) -> bool {
    ranges.iter().any(|&(x, y)| a < y && x < b)
}
fn protected_hit(ranges: &[(u64, u64, GapReason)], a: u64, b: u64) -> Option<(GapReason, u64)> {
    ranges
        .iter()
        .filter(|&&(x, y, _)| a < y && x < b)
        .min_by_key(|&&(x, _, _)| x)
        .map(|&(x, y, reason)| (reason, a.max(x).min(y)))
}
fn known_at<'a>(known: &'a [(u64, u64, Perm)], a: u64, b: u64) -> Option<(u64, u64, Perm)> {
    known
        .iter()
        .filter(|&&(x, y, _)| a < y && x < b)
        .max_by_key(|&&(x, _, _)| x)
        .copied()
}

type Shared = std::rc::Rc<std::cell::RefCell<Env>>;

fn access_hook(
    shared: &Shared,
    uc: &mut Unicorn<Vec<Memory>>,
    kind: MemType,
    addr: u64,
    size: usize,
    value: i64,
) -> bool {
    let mut env = shared.borrow_mut();
    if matches!(env.refusal, Refusal::Added { .. }) {
        // The step is being retried after a page was mapped; its events are
        // collected again from the start.
        uc.emu_stop().ok();
        return true;
    }
    if kind == MemType::WRITE && size > 0 {
        let end = addr.saturating_add(size as u64);
        if let Some((reason, at)) = protected_hit(&env.protected, addr, end) {
            env.fault = at;
            env.refusal = Refusal::Refused(reason, at);
            uc.emu_stop().ok();
            return false;
        }
        if let Some((x, y, perm)) = known_at(&env.known, addr, end)
            && !perm.write
        {
            let at = addr.max(x).min(y);
            env.fault = at;
            env.refusal = Refusal::Refused(GapReason::ReadOnly, at);
            uc.emu_stop().ok();
            return false;
        }
    }
    if kind != MemType::WRITE && size > 0 {
        // A read that reaches into bytes the recording did not keep is
        // reported in `gaps` as truncated; the emulator's zero bytes made
        // the instruction's effects visible instead of inventing data.
        let end = addr.saturating_add(size as u64);
        if let Some(at) = env
            .protected
            .iter()
            .filter(|&&(a, b, r)| r == GapReason::Truncated && addr < b && a < end)
            .map(|&(a, b, _)| (addr.max(a), b.min(end)))
            .min_by_key(|&(a, _)| a)
        {
            env.read_gaps.push(at);
        }
    }
    if (1..=8).contains(&size) && uc.get_data().len() < env.events {
        let mask = u64::MAX >> ((8 - size) * 8);
        let op = if kind == MemType::WRITE { "write" } else { "read" };
        uc.get_data_mut().push(Memory {
            op: op.into(),
            address: hex(addr),
            size,
            value: hex(value as u64 & mask),
        });
    }
    true
}

fn fault_hook(
    shared: &Shared,
    _uc: &mut Unicorn<Vec<Memory>>,
    kind: MemType,
    addr: u64,
    size: usize,
    _value: i64,
) -> bool {
    let mut env = shared.borrow_mut();
    if matches!(env.refusal, Refusal::Added { .. }) {
        return false;
    }
    if kind == MemType::FETCH_UNMAPPED || kind == MemType::FETCH_PROT {
        env.refusal = Refusal::Fault;
        return false;
    }
    let end = addr.saturating_add((size as u64).max(1));
    if matches!(kind, MemType::WRITE_UNMAPPED | MemType::WRITE_PROT) {
        // A write into bytes the snapshot never recorded, the function's
        // file code, or a region recorded read-only.
        if let Some((reason, at)) = protected_hit(&env.protected, addr, end) {
            env.fault = at;
            env.refusal = Refusal::Refused(reason, at);
            return false;
        }
        if let Some((x, y, perm)) = known_at(&env.known, addr, end)
            && !perm.write
        {
            let at = addr.max(x).min(y);
            env.fault = at;
            env.refusal = Refusal::Refused(GapReason::ReadOnly, at);
            return false;
        }
    }
    if overlaps(&env.blocked, addr, end) {
        env.refusal = Refusal::Fault;
        return false;
    }
    let page = addr & !(PAGE - 1);
    if env.pages.contains_key(&page) {
        // Mapped but the access is not allowed: a read of a non-readable
        // page, or a write the checks above did not attribute.
        env.refusal = Refusal::Fault;
        return false;
    }
    if env.late >= MAX_LATE_PAGES {
        env.refusal = Refusal::Fault;
        return false;
    }
    // Inside an accepted region the page takes that region's recorded
    // permission (readable, since it was accepted); outside, the emulator
    // supplies a private page so the instruction's effects can be seen and
    // the gap is reported.
    let (prot, known) = match known_at(&env.known, addr, end) {
        Some((_, _, perm)) => (perm.prot(), true),
        None => (Prot::ALL, false),
    };
    env.refusal = Refusal::Added { page, prot, known };
    false
}

impl Program {
    pub fn decode(entry: u64, code: &[(u64, String)]) -> Result<Self, String> {
        if code.is_empty() || code.len() > 4096 {
            return Err("单函数最多允许 4096 条已解码指令".into());
        }
        let mut ops = BTreeMap::new();
        let mut pages = BTreeSet::new();
        let mut formatter = IntelFormatter::new();
        for (addr, raw) in code {
            // Small Mach-O dylibs can have __text in the first image page.
            // The guest code page stays execute-only, even at base zero.
            if raw.is_empty() || raw.len() > 30 || raw.len() % 2 != 0 || !raw.is_ascii() || *addr == 0
            {
                return Err("指令地址或长度无效".into());
            }
            let bytes = unhex_bytes(raw, 15).ok_or("指令字节无效")?;
            let mut decoder = Decoder::with_ip(64, &bytes, *addr, DecoderOptions::NONE);
            let i = decoder.decode();
            if i.is_invalid() || i.len() != bytes.len() {
                return Err(format!("{addr:#x} 指令边界不一致"));
            }
            let mut text = String::new();
            formatter.format(&i, &mut text);
            if ops
                .insert(
                    *addr,
                    Op {
                        decoded: i,
                        bytes,
                        text,
                        action: classify(&i),
                    },
                )
                .is_some()
            {
                return Err("重复的指令地址".into());
            }
            pages.insert(*addr & !(PAGE - 1));
            pages.insert((i.next_ip() - 1) & !(PAGE - 1));
        }
        if pages.len() > 64 || !ops.contains_key(&entry) {
            return Err("函数入口缺失或代码分布超过 64 页".into());
        }
        let mut end = 0;
        for (pc, op) in &ops {
            if *pc < end {
                return Err("指令区间重叠，无法确定执行边界".into());
            }
            end = pc
                .checked_add(op.bytes.len() as u64)
                .ok_or("指令地址超出范围")?;
        }
        Ok(Self { ops, pages })
    }

    fn span(&self) -> (u64, u64) {
        let start = self.ops.first_key_value().map(|(pc, _)| *pc);
        let end = self
            .ops
            .last_key_value()
            .map(|(pc, op)| *pc + op.bytes.len() as u64);
        (start.unwrap_or(0), end.unwrap_or(0))
    }

    /// The function's file bytes packed contiguously inside the instruction
    /// span, valid only when the decoded instructions cover that span from
    /// start to end without gaps or overlap.
    fn base(&self) -> Base {
        let (lo, hi) = self.span();
        let mut bytes = Vec::with_capacity((hi - lo) as usize);
        let mut next = lo;
        for (pc, op) in &self.ops {
            if *pc != next {
                return Base { lo, hi, bytes: Vec::new(), valid: false };
            }
            bytes.extend_from_slice(&op.bytes);
            next += op.bytes.len() as u64;
        }
        let valid = next == hi && !bytes.is_empty();
        Base { lo, hi, bytes, valid }
    }

    pub fn execute(&self, request: &Run) -> Result<Trace, String> {
        if !self.ops.contains_key(&request.entry) {
            return Err("模拟请求与已加载的函数不匹配".into());
        }
        if let Some(snap) = &request.snapshot {
            if request.version != crate::protocol::VERSION {
                return Err("不支持的模拟请求或协议版本".into());
            }
            if request.checkpoint.is_some() || request.buffer.is_some() {
                return Err("快照回放不接受手工缓冲区或断点".into());
            }
            return self.replay(request, snap);
        }
        let checkpoint = match &request.checkpoint {
            Some(c) => {
                if request.version != crate::protocol::MANUAL_VERSION {
                    return Err("不支持的模拟请求或协议版本".into());
                }
                if request.buffer.is_none()
                    || c.data.len() != 32
                    || !flags_ok(c.flags)
                    || !self.ops.contains_key(&c.pc)
                {
                    return Err("录制快照的地址、算术标志或数据长度不受支持".into());
                }
                Some(c)
            }
            None => None,
        };
        self.manual(request, checkpoint)
    }

    fn manual(&self, request: &Run, mut checkpoint: Option<&Checkpoint>) -> Result<Trace, String> {
        // Guest code stays apart from the private stack, buffer and
        // trampolines, and no decoded page may coincide with a private range.
        let (lo, hi) = MANUAL_WINDOW;
        if self.pages.iter().any(|p| *p + PAGE > lo && *p < hi) {
            return Err("指令地址或长度无效".into());
        }
        let mut uc = Unicorn::new_with_data(Arch::X86, Mode::MODE_64, Vec::<Memory>::new())
            .map_err(error)?;
        for page in &self.pages {
            uc.mem_map(*page, PAGE, Prot::EXEC).map_err(error)?;
        }
        for (pc, op) in &self.ops {
            uc.mem_write(*pc, &op.bytes).map_err(error)?;
        }
        uc.mem_map(STACK, 0x10000, Prot::READ | Prot::WRITE)
            .map_err(error)?;
        uc.mem_map(EXIT, PAGE, Prot::EXEC).map_err(error)?;
        uc.mem_write(SP, &EXIT.to_le_bytes()).map_err(error)?;
        uc.reg_write(R::RSP, SP).map_err(error)?;
        let mut args = request.args;
        if let Some((n, bytes)) = &request.buffer {
            uc.mem_map(BUFFER, PAGE, Prot::READ | Prot::WRITE)
                .map_err(error)?;
            uc.mem_write(BUFFER, bytes).map_err(error)?;
            args[*n] = BUFFER;
        }
        for ((reg, _), arg) in REGS.iter().zip(args) {
            uc.reg_write(*reg, arg).map_err(error)?;
        }
        uc.add_mem_hook(
            HookType::MEM_READ_AFTER | HookType::MEM_WRITE,
            1,
            0,
            |uc, kind, addr, size, value| {
                if (1..=8).contains(&size) && uc.get_data().len() < 8 {
                    let mask = u64::MAX >> ((8 - size) * 8);
                    let op = if kind == MemType::WRITE {
                        "write"
                    } else {
                        "read"
                    };
                    uc.get_data_mut().push(Memory {
                        op: op.into(),
                        address: hex(addr),
                        size,
                        value: hex(value as u64 & mask),
                    });
                }
                true
            },
        )
        .map_err(error)?;
        let mut values = snapshot(&uc)?;
        let entry = self.span().0;
        let mut trace = Trace {
            backend: "Unicorn · x86_64".into(),
            entry: hex(entry),
            initial: changed(&values, None),
            last: Registers::new(),
            steps: Vec::with_capacity(request.steps),
            buffer: request.buffer.clone(),
            path: None,
            snapshot: None,
            stop: String::new(),
            detail: String::new(),
        };
        let mut pc = entry;
        let start = Instant::now();
        let (stop, detail) = loop {
            if trace.steps.len() >= request.steps {
                break (
                    Stop::Limit,
                    format!("已达到 {} 步上限，下一条 {pc:#x}", request.steps),
                );
            }
            if start.elapsed() > Duration::from_millis(750) {
                break (Stop::Timeout, format!("模拟超时，停在 {pc:#x}"));
            }
            let Some(op) = self.ops.get(&pc) else {
                break (Stop::External, format!("{pc:#x} 不在当前函数的指令集合内"));
            };
            // Rebuild the guest's private stack and temporaries from the entry
            // inputs. At the first hit restore the observed data and ALU
            // flags. Never import the real process stack or host pointers.
            if let Some(c) = checkpoint
                && c.pc == pc
            {
                if !trace.steps.is_empty()
                    && uc.mem_read_as_vec(BUFFER, 32).map_err(error)? != c.data
                {
                    return Err("模拟到断点前的内存与起始快照不同，已停止回放".into());
                }
                uc.mem_write(BUFFER, &c.data).map_err(error)?;
                uc.reg_write(R::EFLAGS, c.flags | 2).map_err(error)?;
                values = snapshot(&uc)?;
                if trace.steps.is_empty() {
                    trace.initial = changed(&values, None);
                }
                checkpoint = None;
            }
            match op.action {
                Action::Call => break (Stop::Call, format!("{pc:#x} 调用前停止 · {}", op.text)),
                Action::Block => break (Stop::Unsupported, format!("{pc:#x} 未模拟 · {}", op.text)),
                Action::Return if uc.reg_read(R::RSP).map_err(error)? != SP => {
                    break (Stop::Fault, "返回时栈指针与入口不一致".to_owned());
                }
                _ => {}
            }
            // Never continue past a decoded boundary. The host also enforces
            // a wall-clock deadline independently of the emulator.
            let result = uc.emu_start(pc, EXIT, 0, 1);
            let next = uc.reg_read(R::RIP).map_err(error)?;
            if let Err(e) = result {
                if !matches!(e, uc_error::FETCH_UNMAPPED | uc_error::FETCH_PROT) || next == pc {
                    break (
                        Stop::Fault,
                        format!("{pc:#x} · {} · {e:?}，仅展示已完成步骤", op.text),
                    );
                }
            }
            let after = snapshot(&uc)?;
            trace.steps.push(Step {
                pc: hex(pc),
                instruction: op.text.clone(),
                next: hex(next),
                changes: changed(&after, Some(&values)),
                memory: std::mem::take(uc.get_data_mut()),
            });
            values = after;
            pc = next;
            if op.action == Action::Return {
                break if pc == EXIT {
                    (
                        Stop::Returned,
                        "函数已返回，RAX 为此路径的寄存器值".to_owned(),
                    )
                } else {
                    (Stop::External, format!("返回地址被改写为 {pc:#x}"))
                };
            }
        };
        if checkpoint.is_some() {
            return Err(format!("模拟没有到达录制断点 · {detail}"));
        }
        trace.stop = stop.name().to_owned();
        trace.detail = detail;
        trace.last = changed(&values, None);
        let layout = path::Layout::Manual {
            stack: (STACK, STACK + 0x10000),
            buffer: request.buffer.as_ref().map(|(k, _)| (BUFFER, *k)),
        };
        trace.path = Some(path::reconstruct(self, request, &trace, &layout));
        Ok(trace)
    }
}

impl Program {
    /// Compare recorded code bytes with the function's file bytes where they
    /// overlap inside the decoded span, reporting runs that differ.
    fn check_code(&self, base: &Base, start: u64, data: &[u8], out: &mut Vec<Changed>) {
        let (lo, hi) = self.span();
        let a = start.max(lo);
        let b = (start + data.len() as u64).min(hi);
        if a >= b {
            return;
        }
        let recorded = &data[(a - start) as usize..(b - start) as usize];
        let Some(file) = base.read(a, recorded.len()) else {
            return;
        };
        for_each_diff(a, recorded, file, out);
    }

    /// Map and restore a recorded process snapshot, then execute from
    /// `snap.pc` inside the decoded function. Accesses are observed with the
    /// same hooks as manual mode. Memory the snapshot lacks is mapped on
    /// demand and reported in `snapshot.gaps`; writes to unrecorded bytes or
    /// to the function's file bytes are refused rather than invented.
    fn replay(&self, request: &Run, snap: &Snapshot) -> Result<Trace, String> {
        let registers = parse_registers(snap)?;
        let (lo, hi) = self.span();
        if !(lo..hi).contains(&snap.pc) || !self.ops.contains_key(&snap.pc) {
            return Err("快照位置不在当前函数内".into());
        }
        if snap.regions.len() > 4096 {
            return Err("快照内存区域过多".into());
        }
        // Index 8 is RSP in `REGS`; a zero stack cannot hold a return slot.
        if registers[8] == 0 {
            return Err("快照栈指针无效".into());
        }
        // Address spaces: the decoded program is keyed by module file
        // addresses; snapshot regions and registers are runtime addresses.
        // A runtime address equals its file address plus `slide`.
        let slide = snap.slide;
        if slide % PAGE != 0 || snap.pc.checked_add(slide).is_none() {
            return Err("快照地址偏移无效".into());
        }
        let site = snap.pc + slide;
        // Runtime address of every decoded instruction, mapped back to its
        // file address for reporting.
        let ops_rt: BTreeMap<u64, u64> = self
            .ops
            .keys()
            .filter_map(|pc| pc.checked_add(slide).map(|rt| (rt, *pc)))
            .collect();
        let pages_rt: BTreeSet<u64> = self
            .pages
            .iter()
            .filter_map(|p| p.checked_add(slide))
            .collect();
        let file_of = |rt: u64| -> u64 {
            ops_rt.get(&rt).copied().unwrap_or(rt)
        };
        let base = self.base();
        let mut outcome = SnapshotOutcome::default();
        // 1. Validate and classify the regions in request order.
        struct Accepted {
            start: u64,
            end: u64,
            perm: Perm,
            data: Vec<u8>,
            restored: u64,
            /// The region holds code; its recorded bytes were compared with
            /// the file above, and the emulator runs the file bytes.
            code: bool,
        }
        let mut accepted: Vec<Accepted> = Vec::with_capacity(snap.regions.len());
        // Pages of regions that are recorded unreadable, or are conflicts.
        // Accesses there fault; no page is mapped to answer them.
        let mut blocked: Vec<(u64, u64)> = Vec::new();
        // The function's own pages are expected in the recording (a code
        // region normally covers them); only the emulator's private
        // trampolines are reserved outright.
        let mut taken: Vec<(u64, u64)> = vec![
            (SNAP_TRAMPOLINE, SNAP_TRAMPOLINE + PAGE),
            (SNAP_EXIT, SNAP_EXIT + PAGE),
        ];
        for region in &snap.regions {
            let Some(end) = region
                .start
                .checked_add(region.size)
                .filter(|e| region.size > 0 && *e <= (1u64 << 48))
            else {
                return Err("快照内存区域大小无效".into());
            };
            let perm = Perm::parse(&region.perm)?;
            let data = unhex_bytes(&region.data, region.size as usize).ok_or("快照内存数据无效")?;
            let status = if taken.iter().any(|(a, b)| region.start < *b && *a < end) {
                "conflict"
            } else if !perm.read {
                "unreadable"
            } else if data.len() as u64 == region.size {
                "mapped"
            } else {
                "partial"
            };
            let restored = if matches!(status, "mapped" | "partial") {
                data.len() as u64
            } else {
                0
            };
            outcome.regions.push(MappedRegion {
                start: hex(region.start),
                size: region.size,
                name: region.name.clone(),
                status: status.into(),
                restored,
            });
            let (from, reason) = match status {
                "conflict" => (region.start, Some("conflict")),
                "unreadable" => (region.start, Some("unreadable")),
                "partial" if restored == 0 => (region.start, Some("unrecorded")),
                "partial" => (region.start + restored, Some("truncated")),
                _ => (0, None),
            };
            if let Some(reason) = reason {
                outcome.gaps.push(Gap {
                    start: hex(from),
                    end: hex(end),
                    reason: reason.into(),
                });
            }
            if status == "conflict" || status == "unreadable" {
                blocked.push((region.start, end));
                continue;
            }
            taken.push((region.start, end));
            if region.code {
                // Recorded code lives at runtime addresses; the file bytes
                // come from the decoded span translated by the slide.
                if region.start >= slide {
                    self.check_code(
                        &base,
                        region.start - slide,
                        &data,
                        &mut outcome.code_mismatch,
                    );
                }
            }
            // Recorded bytes go into the emulator. For a code region, file
            // bytes inside the decoded span are written on top afterwards
            // (below); its diff baseline is the file bytes over that span.
            accepted.push(Accepted {
                start: region.start,
                end,
                perm,
                data: data[..restored as usize].to_vec(),
                restored,
                code: region.code,
            });
        }
        // 2. Pages actually mapped up front: only the recorded prefix of each
        // accepted region. A region with no recorded bytes (the recorder
        // skipped it for budget) maps nothing until an access asks for it.
        let mut pages: BTreeMap<u64, Perm> = BTreeMap::new();
        for a in &accepted {
            if a.restored == 0 {
                continue;
            }
            let first = a.start & !(PAGE - 1);
            let last = (a.start + a.restored - 1) & !(PAGE - 1);
            for page in (first..=last).step_by(PAGE as usize) {
                let e = pages.entry(page).or_default();
                *e = e.union(a.perm);
            }
        }
        for page in &pages_rt {
            let e = pages.entry(*page).or_insert(Perm { read: true, write: false, exec: true });
            e.exec = true;
        }
        if pages.len() > MAX_SNAPSHOT_PAGES {
            return Err("快照内存页过多".into());
        }
        // 3. Ranges a write may not change: each region's unrecorded tail,
        // and every decoded instruction's file bytes. Writes there would
        // invent memory or alter the program itself.
        let mut protected: Vec<(u64, u64, GapReason)> = Vec::new();
        for a in &accepted {
            let tail = a.start + a.restored;
            if tail < a.end {
                protected.push((tail, a.end, GapReason::Truncated));
            }
        }
        for rt in ops_rt.keys() {
            let op = &self.ops[&ops_rt[rt]];
            protected.push((*rt, *rt + op.bytes.len() as u64, GapReason::Code));
        }
        let known: Vec<(u64, u64, Perm)> =
            accepted.iter().map(|a| (a.start, a.end, a.perm)).collect();
        // Diff baseline: the bytes the emulator holds after restoring the
        // snapshot. For data regions that is the recorded prefix. For code
        // regions it is the recorded prefix with the function's file bytes
        // over the decoded span: recorded code bytes that disagree with the
        // file are reported in `code_mismatch` instead of as a diff.
        let before: Vec<(u64, u64, Vec<u8>)> = accepted
            .iter()
            .filter(|a| a.restored > 0)
            .filter_map(|a| {
                let mut base_bytes = a.data.clone();
                if a.code && a.start >= slide {
                    let lo2 = a.start.saturating_sub(slide).max(lo);
                    let hi2 = (a.start + a.restored - slide).min(hi);
                    if lo2 < hi2 {
                        let file = base.read(lo2, (hi2 - lo2) as usize)?;
                        let off = (lo2 + slide - a.start) as usize;
                        base_bytes[off..off + file.len()].copy_from_slice(file);
                    }
                }
                Some((a.start, a.start + a.restored, base_bytes))
            })
            .collect();
        // 4. The emulator.
        let mut uc = Unicorn::new_with_data(Arch::X86, Mode::MODE_64, Vec::<Memory>::new())
            .map_err(error)?;
        // Map contiguous runs of equal permission with one call: Unicorn's
        // map operation slows down with the number of separate regions, and a
        // recording within the recorder's 32 MiB budget can span thousands
        // of pages.
        for (start, len, perm) in runs(&pages) {
            uc.mem_map(start, len, perm.prot()).map_err(error)?;
        }
        for a in &accepted {
            if a.restored > 0 {
                uc.mem_write(a.start, &a.data).map_err(error)?;
            }
        }
        uc.mem_map(SNAP_TRAMPOLINE, PAGE, Prot::READ | Prot::EXEC)
            .map_err(error)?;
        uc.mem_map(SNAP_EXIT, PAGE, Prot::READ | Prot::EXEC)
            .map_err(error)?;
        uc.mem_write(SNAP_TRAMPOLINE, &[0xc3]).map_err(error)?;
        // File bytes of the decoded function override recorded code bytes.
        for (rt, pc) in &ops_rt {
            uc.mem_write(*rt, &self.ops[pc].bytes).map_err(error)?;
        }
        for ((reg, _), value) in REGS.iter().zip(registers) {
            uc.reg_write(*reg, if *reg == R::EFLAGS { value | 2 } else { value })
                .map_err(error)?;
        }
        outcome.code_mismatch.sort_by(|a, b| a.address.cmp(&b.address));
        let shared: Shared = std::rc::Rc::new(std::cell::RefCell::new(Env {
            before,
            pages: pages.clone(),
            known,
            protected,
            blocked,
            events: EVENTS_PER_STEP,
            late: 0,
            refusal: Refusal::Done,
            fault: 0,
            read_gaps: Vec::new(),
        }));
        {
            let first = shared.clone();
            uc.add_mem_hook(
                HookType::MEM_READ_AFTER | HookType::MEM_WRITE,
                1,
                0,
                move |uc, kind, addr, size, value| access_hook(&first, uc, kind, addr, size, value),
            )
            .map_err(error)?;
            let shared = shared.clone();
            uc.add_mem_hook(
                HookType::MEM_READ_UNMAPPED
                    | HookType::MEM_WRITE_UNMAPPED
                    | HookType::MEM_FETCH_UNMAPPED
                    | HookType::MEM_READ_PROT
                    | HookType::MEM_WRITE_PROT
                    | HookType::MEM_FETCH_PROT,
                1,
                0,
                move |uc, kind, addr, size, value| fault_hook(&shared, uc, kind, addr, size, value),
            )
            .map_err(error)?;
        }
        let mut values = snapshot(&uc)?;
        let mut trace = Trace {
            backend: "Unicorn · x86_64".into(),
            entry: hex(request.entry),
            initial: changed(&values, None),
            last: Registers::new(),
            steps: Vec::with_capacity(request.steps),
            buffer: None,
            path: None,
            snapshot: None,
            stop: String::new(),
            detail: String::new(),
        };
        // `site` and everything the emulator's RIP holds is a runtime address.
        let mut pc = site;
        let start = Instant::now();
        let (stop, detail) = loop {
            if trace.steps.len() >= request.steps {
                break (
                    Stop::Limit,
                    format!(
                        "已达到 {} 步上限，下一条 {:#x}",
                        request.steps,
                        file_of(pc)
                    ),
                );
            }
            if start.elapsed() > Duration::from_millis(750) {
                break (
                    Stop::Timeout,
                    format!("模拟超时，停在 {:#x}", file_of(pc)),
                );
            }
            let Some(&op_pc) = ops_rt.get(&pc) else {
                break (
                    Stop::External,
                    format!("{:#x} 不在当前函数的指令集合内", file_of(pc)),
                );
            };
            let op = &self.ops[&op_pc];
            match op.action {
                Action::Call => break (
                    Stop::Call,
                    format!("{:#x} 调用前停止 · {}", file_of(pc), op.text),
                ),
                Action::Block => break (
                    Stop::Unsupported,
                    format!("{:#x} 未模拟 · {}", file_of(pc), op.text),
                ),
                _ => {}
            }
            let saved = values;
            if op.action == Action::Return {
                // A return leaves the decoded function. x86_64 `ret` pops the
                // return address at the CURRENT rsp and then adds 8. Execute
                // it only when its target lies in the decoded set; otherwise
                // report the recorded return address without fetching it.
                let rsp = uc.reg_read(R::RSP).map_err(error)?;
                let slot = rsp;
                if uc.mem_read_as_vec(slot, 8).is_err() {
                    // The return slot is outside everything the recording
                    // covers; report where it would come from and stop.
                    outcome.gaps.push(Gap {
                        start: hex(slot),
                        end: hex(slot + 8),
                        reason: "unmapped".into(),
                    });
                    break (
                        Stop::Fault,
                        format!("{:#x} · {} · 返回地址所在页未记录", file_of(pc), op.text),
                    );
                }
                let target = uc
                    .mem_read_as_vec(slot, 8)
                    .ok()
                    .and_then(|b| b.try_into().ok())
                    .map(u64::from_le_bytes);
                let Some(target) = target else {
                    break (
                        Stop::Fault,
                        format!("{:#x} · {} · 返回地址不可读", file_of(pc), op.text),
                    );
                };
                let after = {
                    let mut a = saved;
                    a[8] = rsp.wrapping_add(8);
                    a[16] = saved[16] | 2;
                    a
                };
                trace.steps.push(Step {
                    pc: hex(file_of(pc)),
                    instruction: op.text.clone(),
                    next: hex(file_of(target)),
                    changes: changed(&after, Some(&saved)),
                    memory: vec![Memory {
                        op: "read".into(),
                        address: hex(slot),
                        size: 8,
                        value: hex(target),
                    }],
                });
                values = after;
                for ((reg, _), value) in REGS.iter().zip(after) {
                    uc.reg_write(*reg, value).map_err(error)?;
                }
                break if ops_rt.contains_key(&target) {
                    (
                        Stop::External,
                        format!("返回地址 {:#x} 仍在当前函数内，未继续执行", file_of(target)),
                    )
                } else {
                    (
                        Stop::Returned,
                        format!(
                            "函数已返回到 {target:#x}（位于当前函数之外，未继续执行）"
                        ),
                    )
                };
            }
            let mut attempts = 0;
            let (next, outcome_step) = loop {
                attempts += 1;
                {
                    let mut env = shared.borrow_mut();
                    env.refusal = Refusal::Done;
                    env.fault = 0;
                    env.read_gaps.clear();
                }
                uc.get_data_mut().clear();
                let result = uc.emu_start(pc, SNAP_EXIT, 0, 1);
                let next = uc.reg_read(R::RIP).map_err(error)?;
                let refusal = shared.borrow().refusal;
                match refusal {
                    Refusal::Added { page, prot, known } => {
                        if uc.mem_map(page, PAGE, prot).is_err() {
                            break (next, StepResult::Fault("按需映射页面失败"));
                        }
                        {
                            let mut env = shared.borrow_mut();
                            env.late += 1;
                            let perm = if known {
                                env.known
                                    .iter()
                                    .find(|&&(a, b, _)| a < page + PAGE && page < b)
                                    .map_or(Perm { read: true, write: true, exec: false }, |&(_, _, perm)| perm)
                            } else {
                                Perm { read: true, write: true, exec: true }
                            };
                            env.pages.insert(page, perm);
                        }
                        let in_tail = shared
                            .borrow()
                            .protected
                            .iter()
                            .any(|&(a, b, r)| r == GapReason::Truncated && a < page + PAGE && page < b);
                        outcome.gaps.push(Gap {
                            start: hex(page),
                            end: hex(page + PAGE),
                            reason: if in_tail { "truncated" } else { "unmapped" }.into(),
                        });
                        put_back(&mut uc, &saved)?;
                        if attempts > 4 {
                            break (next, StepResult::Fault("访问新增页面后重试次数过多"));
                        }
                    }
                    Refusal::Refused(reason, at) => {
                        put_back(&mut uc, &saved)?;
                        uc.get_data_mut().clear();
                        outcome.gaps.push(Gap {
                            start: hex(at),
                            end: hex(at + 1),
                            reason: reason.name().into(),
                        });
                        break (next, StepResult::Refused(reason, at));
                    }
                    Refusal::Fault => {
                        put_back(&mut uc, &saved)?;
                        uc.get_data_mut().clear();
                        break (next, StepResult::Fault("访问不可读或不可映射的内存"));
                    }
                    Refusal::Done => match result {
                        Ok(()) => break (next, StepResult::Done),
                        Err(e)
                            if next != pc
                                && matches!(
                                    e,
                                    uc_error::FETCH_UNMAPPED | uc_error::FETCH_PROT
                                ) =>
                        {
                            break (next, StepResult::Done)
                        }
                        Err(_) => {
                            put_back(&mut uc, &saved)?;
                            uc.get_data_mut().clear();
                            break (next, StepResult::Fault("指令执行失败"));
                        }
                    },
                }
            };
            let memory = std::mem::take(uc.get_data_mut());
            match outcome_step {
                StepResult::Done => {
                    for (a, b) in &shared.borrow().read_gaps {
                        outcome.gaps.push(Gap {
                            start: hex(*a),
                            end: hex(*b),
                            reason: "truncated".into(),
                        });
                    }
                    let after = snapshot(&uc)?;
                    trace.steps.push(Step {
                        pc: hex(file_of(pc)),
                        instruction: op.text.clone(),
                        next: hex(file_of(next)),
                        changes: changed(&after, Some(&saved)),
                        memory,
                    });
                    values = after;
                    pc = next;
                }
                StepResult::Refused(reason, at) => {
                    // The refused instruction is kept as an observed step
                    // with no register or memory change, and the replay ends.
                    trace.steps.push(Step {
                        pc: hex(file_of(pc)),
                        instruction: op.text.clone(),
                        next: hex(file_of(pc)),
                        changes: Registers::new(),
                        memory: Vec::new(),
                    });
                    break (
                        Stop::Fault,
                        format!(
                            "{:#x} · {} · 写入受保护的内存 {at:#x}（{}），已停止",
                            file_of(pc),
                            op.text,
                            reason.name()
                        ),
                    );
                }
                StepResult::Fault(why) => {
                    break (
                        Stop::Fault,
                        format!("{:#x} · {} · {why}", file_of(pc), op.text),
                    );
                }
            }
        };
        trace.stop = stop.name().to_owned();
        trace.detail = detail;
        trace.last = changed(&values, None);
        // Recorded memory changed by the replay.
        let env = shared.borrow();
        for (start, _, recorded) in &env.before {
            let Ok(now) = uc.mem_read_as_vec(*start, recorded.len()) else {
                continue;
            };
            for_each_diff(*start, recorded, &now, &mut outcome.diffs);
        }
        outcome.gaps.sort_by(|a, b| a.start.cmp(&b.start));
        outcome.gaps.dedup_by(|a, b| a.start == b.start && a.end == b.end && a.reason == b.reason);
        trace.snapshot = Some(outcome);
        let layout = path::Layout::Snapshot { stack: stack_range(snap) };
        trace.path = Some(path::reconstruct(self, request, &trace, &layout));
        Ok(trace)
    }
}

#[derive(Clone, Copy, PartialEq)]
enum StepResult {
    Done,
    Refused(GapReason, u64),
    Fault(&'static str),
}

/// Put all registers back after an instruction was undone. RIP is set by
/// the next `emu_start`'s begin address.
fn put_back(uc: &mut Unicorn<Vec<Memory>>, saved: &[u64; 17]) -> Result<(), String> {
    for ((reg, _), value) in REGS.iter().zip(saved) {
        uc.reg_write(*reg, *value).map_err(error)?;
    }
    Ok(())
}

fn for_each_diff(start: u64, before: &[u8], after: &[u8], out: &mut Vec<Changed>) {
    let mut i = 0;
    while i < before.len().min(after.len()) {
        if before[i] == after[i] {
            i += 1;
            continue;
        }
        let begin = i;
        while i < before.len().min(after.len()) && before[i] != after[i] {
            i += 1;
        }
        out.push(Changed {
            address: hex(start + begin as u64),
            size: i - begin,
            before: hex_bytes(&before[begin..i]),
            after: hex_bytes(&after[begin..i]),
        });
    }
}

/// Contiguous page runs with identical permissions: (start, byte length, perm).
fn runs(pages: &BTreeMap<u64, Perm>) -> Vec<(u64, u64, Perm)> {
    let mut out: Vec<(u64, u64, Perm)> = Vec::new();
    for (&page, &perm) in pages {
        match out.last_mut() {
            Some((start, len, last)) if *last == perm && *start + *len == page => {
                *len += PAGE;
            }
            _ => out.push((page, PAGE, perm)),
        }
    }
    out
}

fn hex_bytes(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Stack bytes the replay calls the stack: the recorded `rsp` plus the room
/// for the current frame's pushes (up to 64 KiB below) and the red zone
/// (128 bytes) plus register parameter slots above.
fn stack_range(snap: &Snapshot) -> (u64, u64) {
    let rsp = snap
        .registers
        .get("rsp")
        .and_then(|s| unhex(s.trim()))
        .unwrap_or(0);
    (rsp.saturating_sub(0x10000), rsp.saturating_add(0x80 + 8 * 8))
}
