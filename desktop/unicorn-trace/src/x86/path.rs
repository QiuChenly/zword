//! Path-local expressions for a completed prefix. Never render a guessed
//! definition just because an unknown instruction happened to preserve a value.
use super::{Program, hex};
use crate::protocol::{PathView, Run, Statement, Trace};
use iced_x86::{
    ConditionCode, FlowControl, Instruction, InstructionInfoFactory, Mnemonic, OpAccess, OpKind,
    Register as Reg,
};
use std::collections::{BTreeMap, BTreeSet};

/// Where the observed memory of this run lives. Manual mode has a private
/// stack and one optional private buffer; snapshot replay has the recorded
/// process's own addresses, its stack around the recorded `rsp`, and the
/// mapped pages.
pub(super) enum Layout {
    Manual {
        stack: (u64, u64),
        buffer: Option<(u64, usize)>,
    },
    Snapshot {
        stack: (u64, u64),
    },
}
impl Layout {
    fn in_stack(&self, addr: u64) -> bool {
        let (lo, hi) = match self {
            Self::Manual { stack, .. } | Self::Snapshot { stack, .. } => *stack,
        };
        lo <= addr && addr < hi
    }
    /// A named place for the address, without inventing field names.
    /// Manual mode calls the private buffer by name and offset. Snapshot
    /// replays keep the recorded addresses: stack slots use the stack
    /// range around the recorded `rsp`, anything else is `memory[0x..]`.
    fn place(&self, addr: u64) -> String {
        match self {
            Self::Manual { buffer: Some((base, _)), .. } if *base <= addr => {
                format!("buffer + {:#x}", addr - base)
            }
            Self::Manual { .. } => format!("memory[{addr:#x}]"),
            Self::Snapshot { stack } if self.in_stack(addr) => {
                format!("stack + {:#x}", addr - stack.0)
            }
            Self::Snapshot { .. } => format!("memory[{addr:#x}]"),
        }
    }
    fn is_snapshot(&self) -> bool {
        matches!(self, Self::Snapshot { .. })
    }
}

#[derive(Clone)]
struct Expr {
    n: u64,
    text: String,
    constant: bool,
    width: usize,
}
fn mask(bits: usize) -> u64 {
    u64::MAX >> (64 - bits)
}
impl Expr {
    fn literal(n: u64) -> Self {
        Self {
            n,
            text: if n < 10 { n.to_string() } else { hex(n) },
            constant: true,
            width: 64,
        }
    }
    fn symbol(n: u64, text: String) -> Self {
        Self {
            n,
            text,
            constant: false,
            width: 64,
        }
    }
    fn narrow(self, bits: usize) -> Self {
        if bits >= self.width {
            return self;
        }
        let n = self.n & mask(bits);
        if self.constant {
            return Self::literal(n);
        }
        Self {
            width: bits,
            ..Self::symbol(n, format!("u{bits}({})", self.text))
        }
    }
    fn binary(self, op: &str, b: Self, bits: usize) -> Option<Self> {
        let (x, y) = (self.n, b.n);
        let n = match op {
            "+" => x.wrapping_add(y),
            "-" => x.wrapping_sub(y),
            "*" => x.wrapping_mul(y),
            "&" => x & y,
            "|" => x | y,
            "^" => x ^ y,
            "<<" if y < bits as u64 => x << y,
            ">>" if y < bits as u64 => x >> y,
            _ => return None,
        } & mask(bits);
        if self.constant && b.constant {
            return Some(Self::literal(n));
        }
        if self.text.len() + b.text.len() > 340 {
            return None;
        }
        if b.constant && ((y == 0 && matches!(op, "+" | "-" | "|" | "^")) || (y == 1 && op == "*"))
        {
            return Some(self.narrow(bits));
        }
        let text = format!("({} {op} {})", self.text, b.text);
        Some(Self::symbol(n, text).narrow(bits))
    }
}

fn number(s: &str) -> Option<u64> {
    u64::from_str_radix(s.strip_prefix("0x")?, 16).ok()
}
const ARGS: [Reg; 6] = [Reg::RDI, Reg::RSI, Reg::RDX, Reg::RCX, Reg::R8, Reg::R9];
fn name(r: Reg) -> Option<&'static str> {
    use Reg::*;
    Some(match r.full_register() {
        RDI => "rdi",
        RSI => "rsi",
        RDX => "rdx",
        RCX => "rcx",
        R8 => "r8",
        R9 => "r9",
        RAX => "rax",
        RBX => "rbx",
        RBP => "rbp",
        RSP => "rsp",
        R10 => "r10",
        R11 => "r11",
        R12 => "r12",
        R13 => "r13",
        R14 => "r14",
        R15 => "r15",
        _ => return Option::None,
    })
}

type Regs = BTreeMap<Reg, Expr>;
fn get(regs: &Regs, reg: Reg) -> Option<Expr> {
    if !reg.is_gpr() || matches!(reg, Reg::AH | Reg::BH | Reg::CH | Reg::DH) {
        return None;
    }
    Some(
        regs.get(&reg.full_register())?
            .clone()
            .narrow(8 * reg.size()),
    )
}
fn argument(i: &Instruction, k: u32, regs: &Regs, read: &Option<Expr>) -> Option<Expr> {
    if k >= i.op_count() {
        return None;
    }
    match i.op_kind(k) {
        OpKind::Register => get(regs, i.op_register(k)),
        OpKind::Memory => read.clone(),
        _ => i.try_immediate(k).ok().map(Expr::literal),
    }
}
fn expression(i: &Instruction, regs: &Regs, read: &Option<Expr>, bits: usize) -> Option<Expr> {
    use Mnemonic::*;
    let arg = |k| argument(i, k, regs, read);
    let pair = |op| arg(0)?.binary(op, arg(1)?, bits);
    match i.mnemonic() {
        Mov | Movzx => Some(arg(1)?.narrow(bits)),
        Add => pair("+"),
        Sub => pair("-"),
        And => pair("&"),
        Or => pair("|"),
        Xor if i.op0_kind() == OpKind::Register && i.op0_register() == i.op1_register() => {
            Some(Expr::literal(0))
        }
        Xor => pair("^"),
        Shl => pair("<<"),
        Shr => pair(">>"),
        Inc => arg(0)?.binary("+", Expr::literal(1), bits),
        Dec => arg(0)?.binary("-", Expr::literal(1), bits),
        Imul if i.op_count() == 2 => pair("*"),
        Imul if i.op_count() == 3 => arg(1)?.binary("*", arg(2)?, bits),
        Lea if !i.is_ip_rel_memory_operand() => {
            let mut value = if i.memory_base() == Reg::None {
                Expr::literal(0)
            } else {
                get(regs, i.memory_base())?
            };
            if i.memory_index() != Reg::None {
                let index = get(regs, i.memory_index())?.binary(
                    "*",
                    Expr::literal(i.memory_index_scale().into()),
                    bits,
                )?;
                value = value.binary("+", index, bits)?;
            }
            value.binary("+", Expr::literal(i.memory_displacement64()), bits)
        }
        _ => None,
    }
}

// Preserve the branch outcome as a path constraint. Suppress only fully
// constant comparisons. A flag writer we cannot model invalidates the predicate.
struct Compare {
    lhs: Expr,
    rhs: Expr,
    bits: usize,
}
impl Compare {
    fn new(i: &Instruction, regs: &Regs, read: &Option<Expr>) -> Option<Self> {
        let bits = match i.op0_kind() {
            OpKind::Register => i.op0_register().size(),
            OpKind::Memory => i.memory_size().size(),
            _ => return None,
        } * 8;
        if !(1..=64).contains(&bits) {
            return None;
        }
        let a = argument(i, 0, regs, read)?.narrow(bits);
        let b = argument(i, 1, regs, read)?.narrow(bits);
        let (lhs, rhs) = match i.mnemonic() {
            Mnemonic::Cmp | Mnemonic::Sub => (a, b),
            Mnemonic::Test | Mnemonic::And => (
                if a.text == b.text {
                    a
                } else {
                    a.binary("&", b, bits)?
                },
                Expr::literal(0),
            ),
            _ => return None,
        };
        Some(Self { lhs, rhs, bits })
    }
    fn guard(&self, cc: ConditionCode, taken: bool) -> Option<String> {
        use ConditionCode as C;
        let a = self.lhs.n;
        let b = self.rhs.n;
        let signed = |n: u64| ((n << (64 - self.bits)) as i64) >> (64 - self.bits);
        let (test, op, is_signed) = match cc {
            C::e => (a == b, "==", false),
            C::ne => (a != b, "!=", false),
            C::b => (a < b, "<", false),
            C::ae => (a >= b, ">=", false),
            C::be => (a <= b, "<=", false),
            C::a => (a > b, ">", false),
            C::l => (signed(a) < signed(b), "<", true),
            C::ge => (signed(a) >= signed(b), ">=", true),
            C::le => (signed(a) <= signed(b), "<=", true),
            C::g => (signed(a) > signed(b), ">", true),
            _ => return Option::None,
        };
        if test != taken {
            return Option::None;
        }
        let operand = |v: &Expr| {
            if is_signed {
                format!("i{}({})", self.bits, v.text)
            } else {
                v.text.clone()
            }
        };
        let op = if taken {
            op
        } else {
            match op {
                "==" => "!=",
                "!=" => "==",
                "<" => ">=",
                ">=" => "<",
                "<=" => ">",
                ">" => "<=",
                _ => return None,
            }
        };
        Some(format!(
            "{} {op} {}",
            operand(&self.lhs),
            operand(&self.rhs)
        ))
    }
}

// Conditional moves can select equal values. Determine the operand from the
// pre-instruction flags, never by comparing the resulting register to inputs.
fn selected(cc: ConditionCode, flags: u64) -> Option<bool> {
    use ConditionCode as C;
    let (carry, zero, sign, overflow) = (
        flags & 1 != 0,
        flags & 64 != 0,
        flags & 128 != 0,
        flags & 2048 != 0,
    );
    Some(match cc {
        C::e => zero,
        C::ne => !zero,
        C::b => carry,
        C::ae => !carry,
        C::be => carry || zero,
        C::a => !carry && !zero,
        C::l => sign != overflow,
        C::ge => sign == overflow,
        C::le => zero || sign != overflow,
        C::g => !zero && sign == overflow,
        _ => return None,
    })
}

fn emit(view: &mut PathView, step: usize, kind: &str, code: Option<String>, value: String) {
    if view.statements.len() >= 512 {
        view.truncated = true;
        return;
    }
    let derived = code.is_some();
    if !derived {
        view.unknown += 1;
    }
    view.statements.push(Statement {
        step,
        kind: kind.into(),
        code: code.unwrap_or_else(|| format!("observed_{kind}(step_{})", step + 1)),
        value,
        derived,
    });
}

pub(super) fn reconstruct(
    program: &Program,
    request: &Run,
    trace: &Trace,
    layout: &Layout,
) -> PathView {
    let mut view = PathView {
        available: program.ops.len(),
        ..Default::default()
    };
    let mut visited = BTreeSet::new();
    let mut regs = Regs::new();
    let mut actual = trace.initial.clone();
    let mut stack = BTreeMap::<(u64, usize), Expr>::new();
    let mut compare: Option<Compare> = None;
    let mut info = InstructionInfoFactory::new();
    let manual = matches!(layout, Layout::Manual { .. });
    for (slot, r) in ARGS.into_iter().enumerate() {
        let Some(n) = actual.get(name(r).unwrap()).and_then(|s| number(s)) else {
            continue;
        };
        // Manual mode names the six SysV integer argument slots arg1..arg6
        // (or buffer for the one bound to the private buffer). A snapshot
        // replay starts mid-function where those names would be invented:
        // keep the ordinary register names.
        let label = if !manual {
            name(r).unwrap().to_owned()
        } else if request.buffer.as_ref().is_some_and(|(k, _)| *k == slot) {
            "buffer".into()
        } else {
            format!("arg{}", slot + 1)
        };
        regs.insert(r, Expr::symbol(n, label));
    }
    for (k, step) in trace.steps.iter().enumerate() {
        let Some(pc) = number(&step.pc) else {
            view.truncated = true;
            break;
        };
        let Some(op) = program.ops.get(&pc) else {
            view.truncated = true;
            break;
        };
        visited.insert(pc);
        let i = &op.decoded;
        let set_flag = i.flow_control() == FlowControl::Next
            && i.condition_code() != ConditionCode::None
            && i.op_count() == 1;
        let flag_value = if set_flag {
            actual
                .get("rflags")
                .and_then(|s| number(s))
                .and_then(|flags| selected(i.condition_code(), flags))
        } else {
            None
        };
        let mut read = None;
        for m in &step.memory {
            let (Some(addr), Some(n)) = (number(&m.address), number(&m.value)) else {
                view.truncated = true;
                continue;
            };
            let bits = 8 * m.size;
            let local = layout.in_stack(addr);
            if m.op == "read" {
                if local {
                    // x86 may test a single byte of a wider spill. Only slice
                    // an intact write containing the entire little-endian read.
                    let sliced = stack.range(..=(addr, usize::MAX)).next_back().and_then(
                        |(&(start, size), value)| {
                            if addr + m.size as u64 > start + size as u64 {
                                return None;
                            }
                            let v = value
                                .clone()
                                .binary(">>", Expr::literal(8 * (addr - start)), 64)?
                                .narrow(bits);
                            (v.n == n).then_some(v)
                        },
                    );
                    // A stack read that is the tail of a spill this prefix
                    // wrote recovers the value. In manual mode any other
                    // stack read (the return slot, caller-placed arguments)
                    // is not attributed to an expression. In a snapshot
                    // replay the recorded frame's slots were not stored by
                    // this prefix, so they are reported as observed loads.
                    read = match sliced {
                        Some(v) => Some(v),
                        None if layout.is_snapshot() => {
                            let sym = format!("read{}", k + 1);
                            emit(
                                &mut view,
                                k,
                                "read",
                                Some(format!(
                                    "let {sym} = load_u{bits}({})",
                                    layout.place(addr)
                                )),
                                m.value.clone(),
                            );
                            Some(Expr::symbol(n, sym))
                        }
                        None => None,
                    };
                } else {
                    let sym = format!("read{}", k + 1);
                    emit(
                        &mut view,
                        k,
                        "read",
                        Some(format!(
                            "let {sym} = load_u{bits}({})",
                            layout.place(addr)
                        )),
                        m.value.clone(),
                    );
                    read = Some(Expr::symbol(n, sym));
                }
            } else if m.op == "write" {
                let value = if i.op0_kind() == OpKind::Memory && i.memory_size().size() == m.size {
                    if let Some(taken) = flag_value {
                        Some(Expr::literal(u64::from(taken)))
                    } else {
                        expression(i, &regs, &read, bits)
                    }
                    .filter(|e| e.n == n)
                } else {
                    None
                };
                if local {
                    view.stack_writes += 1;
                    stack.retain(|&(a, size), _| {
                        a + size as u64 <= addr || addr + m.size as u64 <= a
                    });
                    if let Some(value) = value {
                        stack.insert((addr, m.size), value);
                    }
                } else {
                    let target = layout.place(addr);
                    let code = value.map(|e| format!("store_u{bits}({target}, {})", e.text));
                    emit(&mut view, k, "write", code, m.value.clone());
                }
            }
        }
        let conditional_move = i.flow_control() == FlowControl::Next
            && i.condition_code() != ConditionCode::None
            && i.op_count() == 2
            && i.op0_kind() == OpKind::Register
            && i.op0_register().is_gpr();
        let decision = if set_flag {
            flag_value
        } else if conditional_move {
            actual
                .get("rflags")
                .and_then(|s| number(s))
                .and_then(|flags| selected(i.condition_code(), flags))
        } else if i.flow_control() == FlowControl::ConditionalBranch
            && i.near_branch_target() != i.next_ip()
        {
            Some(number(&step.next) == Some(i.near_branch_target()))
        } else {
            None
        };
        if let Some(taken) = decision {
            view.branches += 1;
            let guard = compare
                .as_ref()
                .and_then(|c| c.guard(i.condition_code(), taken));
            if guard.is_none()
                || !compare
                    .as_ref()
                    .is_some_and(|c| c.lhs.constant && c.rhs.constant)
            {
                emit(
                    &mut view,
                    k,
                    "branch",
                    guard.map(|s| format!("assume({s})")),
                    if set_flag {
                        hex(u64::from(taken))
                    } else if conditional_move {
                        if taken {
                            "选择源值"
                        } else {
                            "保留原值"
                        }
                        .into()
                    } else {
                        step.next.clone()
                    },
                );
            }
        }
        if i.rflags_modified() != 0 {
            compare = Compare::new(i, &regs, &read);
        }
        let dest = i.op0_register();
        let assignment = if let Some(taken) = flag_value
            && i.op0_kind() == OpKind::Register
            && dest.size() == 1
            && !matches!(dest, Reg::AH | Reg::BH | Reg::CH | Reg::DH)
        {
            get(&regs, dest.full_register())
                .and_then(|old| old.binary("&", Expr::literal(!255), 64))
                .and_then(|high| high.binary("|", Expr::literal(u64::from(taken)), 64))
        } else if i.op0_kind() == OpKind::Register && dest.is_gpr() && matches!(dest.size(), 4 | 8)
        {
            if conditional_move {
                decision
                    .and_then(|taken| argument(i, u32::from(taken), &regs, &read))
                    .map(|v| v.narrow(dest.size() * 8))
            } else {
                expression(i, &regs, &read, dest.size() * 8)
            }
        } else {
            None
        };
        for r in info.info(i).used_registers() {
            if matches!(
                r.access(),
                OpAccess::Write
                    | OpAccess::ReadWrite
                    | OpAccess::CondWrite
                    | OpAccess::ReadCondWrite
            ) {
                regs.remove(&r.register().full_register());
            }
        }
        for (key, value) in &step.changes {
            regs.retain(|&r, _| name(r) != Some(key));
            actual.insert(key.clone(), value.clone());
        }
        if let Some(v) = assignment
            && let Some(key) = name(dest)
            && actual.get(key).and_then(|s| number(s)) == Some(v.n)
            && v.text.len() <= 384
        {
            regs.insert(dest.full_register(), v);
        }
        if i.mnemonic() == Mnemonic::Ret && trace.stop == "returned" && k + 1 == trace.steps.len() {
            let value = actual.get("rax").cloned().unwrap_or_default();
            let code = regs
                .get(&Reg::RAX)
                .filter(|e| Some(e.n) == number(&value))
                .map(|e| format!("return {}", e.text));
            emit(&mut view, k, "return", code, value);
        }
    }
    view.visited = visited.len();
    view
}
