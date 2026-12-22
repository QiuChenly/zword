//! An abstract interpreter for straight-line ABI bridges. Only propagate
//! values established by IR. Reject branches, opaque operations, writes
//! outside the frame and calls whose side effects cannot be summarized.
use crate::ir::{
    BinaryOp, CallConvention, ControlTarget, Effect, EffectiveAddress, FunctionIr, LiftStatus,
    Location, RegisterSlice, Value,
};
use serde::Serialize;
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Fact {
    Receiver,
    DynamicClass,
    Saved(&'static str),
    Stack(i64),
    Address(u64),
    Loaded(u64),
    Returned,
    Unknown,
}
impl Fact {
    fn plus(self, d: i64) -> Self {
        match self {
            Self::Stack(n) => n.checked_add(d).map_or(Self::Unknown, Self::Stack),
            Self::Address(n) => n.checked_add_signed(d).map_or(Self::Unknown, Self::Address),
            same if d == 0 => same,
            _ => Self::Unknown,
        }
    }
}

#[derive(Clone)]
struct State<'a> {
    regs: BTreeMap<&'a str, Fact>,
    stack: BTreeMap<i64, Fact>,
    // Only a super send may read one non-frame word, its selector slot.
    selector_load: Option<u64>,
}
impl State<'_> {
    fn get(&self, reg: &str) -> Fact {
        self.regs.get(reg).copied().unwrap_or(Fact::Unknown)
    }
    fn register(&self, s: &RegisterSlice) -> Option<Fact> {
        (s.low_bit == 0 && s.bits == 64).then(|| self.get(&s.root))
    }
    fn address(&self, a: &EffectiveAddress) -> Option<Fact> {
        if a.address_bits != 64
            || a.linear_bits.is_some()
            || a.segment.is_some()
            || a.index.is_some()
        {
            return None;
        }
        match (&a.base, a.absolute) {
            (None, Some(addr)) if a.displacement == 0 => Some(Fact::Address(addr)),
            (Some(base), None) => Some(self.register(base)?.plus(a.displacement)),
            _ => None,
        }
    }
    // Unknown is an ordinary untracked register (e.g. saved padding). None
    // means an unsupported operation or read, even if its result is dead.
    fn value(&self, v: &Value, depth: usize) -> Option<Fact> {
        if depth > 8 {
            return None;
        }
        match v {
            Value::Read { location } => match location.as_ref() {
                Location::Register { slice } => self.register(slice),
                Location::Memory { address, bits: 64 } => match self.address(address)? {
                    Fact::Stack(n) => self.stack.get(&n).copied(),
                    _ => None,
                },
                _ => None,
            },
            Value::Constant { value, bits: 64 } => Some(Fact::Address(*value)),
            Value::Address { address, bits: 64 } => self.address(address),
            Value::Binary {
                left,
                right,
                op,
                bits: 64,
            } => {
                let a = self.value(left, depth + 1)?;
                let b = self.value(right, depth + 1)?;
                match (op, a, b) {
                    (BinaryOp::Or, Fact::Address(0), v) | (BinaryOp::Or, v, Fact::Address(0)) => {
                        Some(v)
                    }
                    (BinaryOp::Add, v, Fact::Address(n)) => Some(v.plus(n as i64)),
                    (BinaryOp::Subtract, v, Fact::Address(n)) => {
                        Some(v.plus((n as i64).checked_neg()?))
                    }
                    _ => None,
                }
            }
            _ => None,
        }
    }
    fn frame(&self, abi: &Abi) -> Option<i64> {
        let Fact::Stack(sp) = self.get(abi.sp) else {
            return None;
        };
        ((-4096..=0).contains(&sp) && sp % 8 == 0).then_some(sp)
    }
    // The only accepted stores cover whole aligned words. A partial or
    // straddling write must stop interpretation, never leave a stale fact.
    fn store(&mut self, ptr: Fact, v: Fact, sp: i64) -> Option<()> {
        let Fact::Stack(offset) = ptr else {
            return None;
        };
        if !(sp..0).contains(&offset) || offset % 8 != 0 {
            return None;
        }
        self.stack.insert(offset, v);
        Some(())
    }
}

struct Abi {
    arg: &'static str,
    selector: &'static str,
    receiver: &'static str,
    ret: &'static str,
    sp: &'static str,
    convention: CallConvention,
    saved: &'static [&'static str],
}
impl Abi {
    fn new(intel: bool) -> Self {
        if intel {
            Self {
                arg: "rdi",
                selector: "rsi",
                receiver: "r13",
                ret: "rax",
                sp: "rsp",
                convention: CallConvention::SysvAmd64,
                saved: &["rbx", "rbp", "r12", "r13", "r14", "r15"],
            }
        } else {
            Self {
                arg: "x0",
                selector: "x1",
                receiver: "x20",
                ret: "x0",
                sp: "sp",
                convention: CallConvention::Aapcs64,
                saved: &[
                    "x19", "x20", "x21", "x22", "x23", "x24", "x25", "x26", "x27", "x28", "x29",
                ],
            }
        }
    }

    fn valid_return(&self, effect: &Effect, state: &State<'_>) -> bool {
        match (self.convention, effect) {
            (CallConvention::SysvAmd64, Effect::Return { stack_pop_bytes: 0 }) => true,
            (
                CallConvention::Aapcs64,
                Effect::RegisterReturn {
                    target: Value::Read { location },
                },
            ) => {
                matches!(location.as_ref(), Location::Register { slice }
                    if slice.root == "x30" && state.register(slice) == Some(Fact::Saved("x30")))
            }
            _ => false,
        }
    }
}

// All operands in an instruction observe the same input state. Delay the
// frame check until writeback, so PUSH and pre-indexed STP can allocate the
// very words they store, and POP/LDP can still read the old top of stack.
fn transfer<'a>(state: &mut State<'a>, abi: &Abi, effects: &'a [Effect]) -> Option<()> {
    let before = state.clone();
    let mut store = None;
    let mut destinations = std::collections::BTreeSet::new();
    for (i, effect) in effects.iter().enumerate() {
        match effect {
            Effect::Write {
                destination: Location::Register { slice },
                value,
                zero_extend_upper: false,
            } if slice.low_bit == 0 && slice.bits == 64 => {
                if !destinations.insert(slice.root.as_str()) {
                    return None;
                }
                let fact = if let Value::Read { location } = value
                    && let Location::Memory { address, bits: 64 } = location.as_ref()
                    && let Fact::Address(slot) = before.address(address)?
                {
                    if state.selector_load.replace(slot).is_some() {
                        return None;
                    }
                    Fact::Loaded(slot)
                } else {
                    before.value(value, 0)?
                };
                state.regs.insert(&slice.root, fact);
            }
            Effect::Write {
                destination: Location::Memory { address, bits: 64 },
                value,
                zero_extend_upper: false,
            } if store.is_none() => {
                store = Some((before.address(address)?, before.value(value, 0)?, None));
            }
            Effect::StorePair {
                address,
                first,
                second,
                element_bits: 64,
            } if store.is_none() && abi.convention == CallConvention::Aapcs64 => {
                store = Some((
                    before.address(address)?,
                    before.value(first, 0)?,
                    Some(before.value(second, 0)?),
                ));
            }
            // Only ignore flags produced alongside the same checked arithmetic.
            Effect::Flags {
                op,
                left,
                right,
                bits: 64,
                ..
            } if i == 1
                && matches!(
                    &effects[0], Effect::Write { value: Value::Binary { op: operation, left: a, right: b, .. }, .. }
                        if op == operation && left == a.as_ref() && right == b.as_ref()
                ) => {}
            _ => return None,
        }
    }
    let sp = state.frame(abi)?;
    state.stack.retain(|offset, _| *offset >= sp);
    if let Some((ptr, first, second)) = store {
        state.store(ptr, first, sp)?;
        if let Some(second) = second {
            state.store(ptr.plus(8), second, sp)?;
        }
    }
    Some(())
}

fn interpret(
    ir: &FunctionIr,
    abi: &Abi,
    entry: &'static str,
    mut call: impl FnMut(&State<'_>, u64, u64) -> Option<Fact>,
) -> Option<()> {
    let [block] = ir.blocks.as_slice() else {
        return None;
    };
    if block.start != ir.entry
        || !block.successors.is_empty()
        || block.instructions.len() > 64
        || ir.opaque_count != 0
    {
        return None;
    }
    let arm = abi.convention == CallConvention::Aapcs64;
    let last = block.instructions.last()?;
    let end = last.address.checked_add(u64::from(last.size))?;
    let mut state = State {
        regs: abi.saved.iter().map(|&s| (s, Fact::Saved(s))).collect(),
        stack: BTreeMap::new(),
        selector_load: None,
    };
    state.regs.insert(abi.sp, Fact::Stack(0));
    state.regs.insert(entry, Fact::Receiver);
    if arm {
        state.regs.insert("x30", Fact::Saved("x30"));
    }
    let initial = state.clone();
    let mut next = ir.entry;
    for (i, insn) in block.instructions.iter().enumerate() {
        if insn.address != next
            || insn.size == 0
            || insn.effects.is_empty()
            || insn.status == LiftStatus::Opaque
        {
            return None;
        }
        next = insn.address.checked_add(u64::from(insn.size))?;
        match insn.effects.as_slice() {
            // lift_function leaves summarized calls Partial. A raw call, a
            // foreign ABI or an additional effect has no such contract.
            [
                Effect::AbiCall {
                    target: ControlTarget::Direct { address },
                    convention,
                    link_address,
                    go_evidence: None,
                },
            ] if *convention == abi.convention && *link_address == arm.then_some(next) => {
                // At x86 entry the stack also holds the return address.
                let entry_alignment = if arm { 0 } else { 8 };
                if state.frame(abi)?.rem_euclid(16) != entry_alignment
                    || (ir.entry..end).contains(address)
                {
                    return None;
                }
                let result = call(&state, *address, insn.address)?;
                state
                    .regs
                    .retain(|k, _| *k == abi.sp || abi.saved.contains(k));
                state.regs.insert(abi.ret, result);
            }
            _ if insn.status != LiftStatus::Exact => return None,
            [effect] if abi.valid_return(effect, &state) => {
                return (i + 1 == block.instructions.len()
                    && state.get(abi.ret) == Fact::Returned
                    && state.get(abi.sp) == Fact::Stack(0)
                    && state.selector_load.is_some() == (entry == abi.receiver)
                    && abi.saved.iter().all(|s| state.get(s) == initial.get(s)))
                .then_some(());
            }
            effects => transfer(&mut state, abi, effects)?,
        }
    }
    None
}

pub(super) fn forwarded(ir: &FunctionIr, intel: bool) -> Option<(u64, u64)> {
    let abi = Abi::new(intel);
    let mut link = None;
    interpret(ir, &abi, abi.arg, |state, target, pc| {
        if link.is_some() || state.get(abi.receiver) != Fact::Receiver {
            return None;
        }
        link = Some((target, pc));
        Some(Fact::Returned)
    })?;
    link
}

#[derive(Serialize)]
pub(super) struct Message<'a> {
    pub selector: &'a str,
    pub type_query: u64,
    pub send: u64,
    pub selector_slot: u64,
}

pub(super) fn super_message<'a, 'b>(
    ir: &FunctionIr,
    intel: bool,
    lookup: impl Fn(u64) -> Option<&'b str>,
    selectors: &'a BTreeMap<u64, String>,
) -> Option<Message<'a>> {
    let abi = Abi::new(intel);
    let mut queried = None;
    let mut result = None;
    interpret(ir, &abi, abi.receiver, |state, target, pc| {
        match lookup(target)? {
            "_swift_getObjectType" if queried.is_none() && state.get(abi.arg) == Fact::Receiver => {
                queried = Some(pc);
                Some(Fact::DynamicClass)
            }
            "_objc_msgSendSuper2" if result.is_none() => {
                let Fact::Stack(base) = state.get(abi.arg) else {
                    return None;
                };
                let Fact::Loaded(slot) = state.get(abi.selector) else {
                    return None;
                };
                if state.stack.get(&base) != Some(&Fact::Receiver)
                    || state.stack.get(&base.checked_add(8)?) != Some(&Fact::DynamicClass)
                {
                    return None;
                }
                let selector = selectors.get(&slot)?.as_str();
                if selector.is_empty() || selector.contains(':') {
                    return None;
                }
                result = Some(Message {
                    selector,
                    type_query: queried?,
                    send: pc,
                    selector_slot: slot,
                });
                Some(Fact::Returned)
            }
            _ => None,
        }
    })?;
    result
}

#[cfg(test)]
mod tests;
