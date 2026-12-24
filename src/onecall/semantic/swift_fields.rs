//! Recover native Swift field accesses from typed storage and lifted effects.
//! Keep runtime calls and whole-value transfers as separate evidence. Only a
//! matching field type and layout can distinguish a word from half a String.
use crate::{
    analysis::{AnalysisStatus, Limits, analyze_function},
    image::Image,
    ir::{
        self, BinaryOp, CallConvention, ControlTarget, Effect, EffectiveAddress, FunctionIr,
        LiftStatus, Location, RegisterSlice, Value,
    },
    macho_fixups::FixupTable,
    macho_meta::{MetaStatus, pointer_source},
    macho_meta_query::ImageMetadata,
    objc::ObjcClass,
    swift::SwiftType,
};
use serde::Serialize;
use std::collections::BTreeMap;
mod bridge;
pub(super) use bridge::string_bridge;
mod constant;
mod guarded;
mod optional_closure;
use optional_closure::Helper;

#[derive(Debug, Serialize)]
pub(super) struct FieldAccess {
    pub(super) field: String,
    pub(super) field_type: String,
    pub(super) offset: u32,
    pub(super) size: u32,
    pub(super) access: &'static str,
    pub(super) weak: bool,
    /// PCs of whole-value loads or stores, or the weak operation itself.
    /// A paired transfer has a single PC. ARC sites are listed separately.
    pub(super) instructions: Vec<u64>,
    pub(super) calls: Vec<(u64, String)>,
    #[serde(skip)]
    pub(super) ownership_helper: Option<(u64, Helper)>,
    #[serde(skip)]
    pub(super) method: Option<Method>,
}

#[derive(Debug)]
pub(super) enum Method {
    Guarded(guarded::Guard),
    ConstantStore {
        literal: String,
        signed: bool,
        descriptor: Option<DescriptorImport>,
    },
}

#[derive(Debug)]
pub(super) struct DescriptorImport {
    pub(super) slot: u64,
    pub(super) symbol: String,
    pub(super) provider: String,
}

// A label or a stub-shaped instruction sequence alone cannot identify the
// runtime. Require the loader binding, its provider and both zero addends.
fn runtime<'a>(
    image: &Image,
    md: &ImageMetadata,
    table: &'a FixupTable,
    pc: u64,
) -> Option<&'a str> {
    let (symbol, "/usr/lib/swift/libswiftCore.dylib" | "@rpath/libswiftCore.dylib") =
        crate::swift::verified_import(image, &md.meta, table, pc)?
    else {
        return None;
    };
    Some(symbol)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Word {
    SelfAt(i64),
    ObjcReceiver,
    ObjcArgument,
    IvarOffset(i64),
    Converted(u8),
    Appended(u8),
    BridgedResult,
    Frame(i64),
    Saved(&'static str),
    Input(u8),
    Field(i64),
    WeakResult,
    Bound { min: bool },
    Immediate(u64),
}
use Word::*;

impl Word {
    fn add(self, delta: i64) -> Option<Self> {
        match self {
            SelfAt(n) => Some(SelfAt(n.checked_add(delta)?)),
            Frame(n) => Some(Frame(n.checked_add(delta)?)),
            v if delta == 0 => Some(v),
            _ => None,
        }
    }
}

struct Abi {
    arm: bool,
    receiver: &'static str,
    sp: &'static str,
    args: [&'static str; 4],
    result: [&'static str; 2],
    saved: &'static [&'static str],
}
impl Abi {
    fn entry(&self) -> State<'static> {
        let mut state = State::default();
        for &reg in self.saved {
            state.regs.insert(reg, Saved(reg));
        }
        if self.arm {
            state.regs.insert("x30", Saved("x30"));
        }
        state.regs.insert(self.receiver, SelfAt(0));
        state.regs.insert(self.sp, Frame(0));
        state
    }

    fn writable(&self, reg: &str) -> bool {
        reg == self.sp
            || self.saved.contains(&reg)
            || self.args.contains(&reg)
            || self.result.contains(&reg)
            || (self.arm && matches!(reg, "x8" | "x9" | "x10" | "x11" | "x30"))
    }

    fn direct_call(&self, ins: &ir::InstructionIr) -> Option<u64> {
        let [
            Effect::AbiCall {
                target: ControlTarget::Direct { address },
                convention,
                link_address,
                go_evidence: None,
            },
        ] = ins.effects.as_slice()
        else {
            return None;
        };
        let expected = if self.arm {
            CallConvention::Aapcs64
        } else {
            CallConvention::SysvAmd64
        };
        let next = ins.address.checked_add(u64::from(ins.size))?;
        (ins.status != LiftStatus::Opaque
            && *convention == expected
            && *link_address == self.arm.then_some(next))
        .then_some(*address)
    }

    fn new(arm: bool) -> Self {
        if arm {
            Self {
                arm,
                receiver: "x20",
                sp: "sp",
                args: ["x0", "x1", "x2", "x3"],
                result: ["x0", "x1"],
                saved: &[
                    "x19", "x20", "x21", "x22", "x23", "x24", "x25", "x26", "x27", "x28", "x29",
                ],
            }
        } else {
            Self {
                arm,
                receiver: "r13",
                sp: "rsp",
                args: ["rdi", "rsi", "rdx", "rcx"],
                result: ["rax", "rdx"],
                saved: &["rbx", "rbp", "r12", "r13", "r14", "r15"],
            }
        }
    }
}

#[derive(Default, Clone)]
struct State<'a> {
    regs: BTreeMap<&'a str, Word>,
    stack: BTreeMap<i64, Word>,
}
impl State<'_> {
    fn get(&self, reg: &str) -> Option<Word> {
        self.regs.get(reg).copied()
    }
    fn reg(&self, s: &RegisterSlice) -> Option<Word> {
        if s.bits != 64 || s.low_bit != 0 {
            return None;
        }
        self.get(&s.root)
    }
    fn addr(&self, a: &EffectiveAddress) -> Option<Word> {
        if a.address_bits != 64
            || a.segment.is_some()
            || a.absolute.is_some()
            || a.linear_bits.is_some()
            || a.index_signed
            || a.scale != 1
        {
            return None;
        }
        let base = self.reg(a.base.as_ref()?)?;
        let address = if let Some(index) = &a.index {
            let (ObjcReceiver, IvarOffset(offset)) = (base, self.reg(index)?) else {
                return None;
            };
            SelfAt(offset)
        } else {
            base
        };
        address.add(a.displacement)
    }
    fn sp(&self, abi: &Abi) -> Option<i64> {
        let Frame(sp) = self.get(abi.sp)? else {
            return None;
        };
        ((-4096..=0).contains(&sp) && sp % 8 == 0).then_some(sp)
    }
    // Only accept address arithmetic, copies (including A64 ORR aliases),
    // constants and full word loads. Unknown operands fail even in dead code.
    fn value(&self, value: &Value, proof: &mut Proof, pc: u64) -> Option<Word> {
        match value {
            Value::Read { location } => match location.as_ref() {
                Location::Register { slice } => self.reg(slice),
                Location::Memory { address, bits: 64 } => match self.addr(address)? {
                    Frame(n) => self.stack.get(&n).copied(),
                    SelfAt(n) => {
                        proof.load(n, pc)?;
                        Some(Field(n))
                    }
                    _ => None,
                },
                _ => None,
            },
            Value::Address { address, bits: 64 } => self.addr(address),
            Value::Constant { value, bits: 64 } => Some(Immediate(*value)),
            Value::Binary {
                op,
                left,
                right,
                bits: 64,
            } => {
                let read = |v: &Value| {
                    let Value::Read { location } = v else {
                        return None;
                    };
                    let Location::Register { slice } = location.as_ref() else {
                        return None;
                    };
                    self.reg(slice)
                };
                match (op, left.as_ref(), right.as_ref()) {
                    (BinaryOp::Or, Value::Constant { value: 0, bits: 64 }, r) => read(r),
                    (BinaryOp::Add, l, Value::Constant { value, bits: 64 }) => {
                        read(l)?.add(*value as i64)
                    }
                    (BinaryOp::Subtract, l, Value::Constant { value, bits: 64 }) => {
                        read(l)?.add((*value as i64).checked_neg()?)
                    }
                    (BinaryOp::Add, l, r) => {
                        let (ObjcReceiver, IvarOffset(n)) = (read(l)?, read(r)?) else {
                            return None;
                        };
                        Some(SelfAt(n))
                    }
                    _ => None,
                }
            }
            _ => None,
        }
    }
}

// The first call identifies the field, access mode and exclusivity scratch
// space. Subsequent operations have to consume or produce that exact value.
#[derive(Default)]
struct Proof {
    write: bool,
    offset: Option<i64>,
    buffer: Option<i64>,
    loads: Vec<i64>,
    stores: Vec<i64>,
    weak: bool,
    instructions: Vec<u64>,
    calls: Vec<(u64, String)>,
    ownership_helper: Option<(u64, Helper)>,
}
impl Proof {
    fn record(&mut self, pc: u64) {
        if self.instructions.last() != Some(&pc) {
            self.instructions.push(pc);
        }
    }
    fn load(&mut self, n: i64, pc: u64) -> Option<()> {
        let base = self.offset?;
        if self.calls.len() != 1
            || self.loads.contains(&n)
            || !self.stores.is_empty()
            || (n != base + 8 && n != base)
        {
            return None;
        }
        self.loads.push(n);
        if !self.write {
            self.record(pc);
        }
        Some(())
    }
    fn store(
        &mut self,
        ptr: Word,
        word: Word,
        pc: u64,
        state: &mut State<'_>,
        sp: i64,
    ) -> Option<()> {
        match ptr {
            Frame(n) if (sp..0).contains(&n) && n % 8 == 0 => {
                if self.buffer.is_some_and(|b| (b..b + 24).contains(&n)) {
                    return None;
                }
                state.stack.insert(n, word);
            }
            SelfAt(n) if self.write && self.calls.len() == 1 => {
                let base = self.offset?;
                // A String needs the old high word, an optional closure both
                // old words. The ownership call below distinguishes them.
                let single = self.loads.is_empty() && n == base && word == Input(0);
                let paired = self.loads.contains(&(base + 8))
                    && ((n == base && word == Input(0)) || (n == base + 8 && word == Input(1)));
                if !(single || paired) || self.stores.contains(&n) {
                    return None;
                }
                self.stores.push(n);
                self.record(pc);
            }
            _ => return None,
        }
        Some(())
    }
    fn call(
        &mut self,
        state: &mut State<'_>,
        abi: &Abi,
        name: &str,
        pc: u64,
        helper: Option<Helper>,
    ) -> Option<()> {
        let sp = state.sp(abi)?;
        if sp.rem_euclid(16) != if abi.arm { 0 } else { 8 } {
            return None;
        }
        let [arg, second, mode, context] = abi.args.map(|r| state.get(r));
        let empty = self.loads.is_empty() && self.stores.is_empty();
        let result = if let Some(helper) = helper {
            let base = self.offset?;
            if self.calls.len() != 1
                || self.loads.len() != 2
                || self.stores.len() != if self.write { 2 } else { 0 }
                || name
                    != if self.write {
                        "_swift_release"
                    } else {
                        "_swift_retain"
                    }
                || arg != Some(Field(base))
                || second != Some(Field(base + 8))
            {
                return None;
            }
            self.ownership_helper = Some((pc, helper));
            None
        } else {
            match (self.calls.len(), name) {
                (0, "_swift_beginAccess") => {
                    let SelfAt(n) = arg? else { return None };
                    let Frame(b) = second? else { return None };
                    if u32::try_from(n).is_err()
                        || n % 8 != 0
                        || b < sp
                        || b > -24
                        || b % 8 != 0
                        || state.stack.range(b..b + 24).next().is_some()
                        || mode != Some(Immediate(u64::from(self.write)))
                        || context != Some(Immediate(0))
                    {
                        return None;
                    }
                    self.offset = Some(n);
                    self.buffer = Some(b);
                    None
                }
                (1, "_swift_bridgeObjectRetain")
                    if !self.write
                        && self.loads.len() == 2
                        && arg == Some(Field(self.offset? + 8)) =>
                {
                    arg
                }
                (1, "_swift_bridgeObjectRelease")
                    if self.write
                        && self.loads == [self.offset? + 8]
                        && self.stores.len() == 2
                        && arg == Some(Field(self.offset? + 8)) =>
                {
                    None
                }
                (1, "_swift_weakLoadStrong")
                    if !self.write && empty && arg == Some(SelfAt(self.offset?)) =>
                {
                    self.weak = true;
                    self.record(pc);
                    Some(WeakResult)
                }
                (1, "_swift_weakAssign")
                    if self.write
                        && empty
                        && arg == Some(SelfAt(self.offset?))
                        && second == Some(Input(0)) =>
                {
                    self.weak = true;
                    self.record(pc);
                    None
                }
                (2, "_swift_release") if self.write && self.weak && arg == Some(Input(0)) => None,
                _ => return None,
            }
        };
        self.calls
            .push((helper.map_or(pc, |h| h.tail), name.into()));
        state
            .regs
            .retain(|r, _| *r == abi.sp || abi.saved.contains(r));
        if let Some(v) = result {
            state.regs.insert(abi.result[0], v);
        }
        Some(())
    }
    fn single_word(&self) -> bool {
        self.calls.len() == 1 // beginAccess only
    }
    fn returned(&self, abi: &Abi, state: &State<'_>) -> Option<()> {
        let base = self.offset?;
        if self.single_word() {
            return if self.write {
                (self.loads.is_empty() && self.stores == [base]).then_some(())
            } else {
                (self.loads == [base] && state.get(abi.result[0]) == Some(Field(base)))
                    .then_some(())
            };
        }
        if self.calls.len() != 2 + usize::from(self.write && self.weak) {
            return None;
        }
        if self.write {
            return Some(());
        }
        let [lo, hi] = abi.result.map(|r| state.get(r));
        if self.weak {
            return (lo == Some(WeakResult)).then_some(());
        }
        (lo == Some(Field(base)) && hi == Some(Field(base + 8))).then_some(())
    }
}

// Both sides of LDP, and the stack adjustment and spill in PUSH, must see
// the old registers. Validate the spill range after the SP writeback.
fn transfer<'a>(
    abi: &Abi,
    state: &mut State<'a>,
    proof: &mut Proof,
    ins: &'a ir::InstructionIr,
) -> Option<()> {
    let old = state.clone();
    let mut stores = Vec::new();
    let mut destinations = std::collections::BTreeSet::new();
    for (i, effect) in ins.effects.iter().enumerate() {
        match effect {
            Effect::Write {
                destination: Location::Register { slice },
                value,
                zero_extend_upper,
            } if slice.low_bit == 0 && destinations.insert(slice.root.as_str()) => {
                let reg = slice.root.as_str();
                if !abi.writable(reg) {
                    return None;
                }
                let word = match (slice.bits, zero_extend_upper, value) {
                    (64, false, _) => old.value(value, proof, ins.address)?,
                    (32, true, Value::Constant { value, bits: 32 })
                        if *value <= u32::MAX.into() =>
                    {
                        Immediate(*value)
                    }
                    (
                        32,
                        true,
                        Value::Binary {
                            op: BinaryOp::Xor,
                            left,
                            right,
                            bits: 32,
                        },
                    ) if !abi.arm
                        && left == right
                        && matches!(left.as_ref(), Value::Read { location }
                            if matches!(location.as_ref(), Location::Register { slice: src } if src == slice)) =>
                    {
                        Immediate(0)
                    }
                    _ => return None,
                };
                state.regs.insert(reg, word);
            }
            Effect::Write {
                destination: Location::Memory { address, bits: 64 },
                value,
                zero_extend_upper: false,
            } if stores.is_empty() => {
                stores.push((old.addr(address)?, old.value(value, proof, ins.address)?));
            }
            Effect::StorePair {
                address,
                element_bits: 64,
                first,
                second,
            } if abi.arm && stores.is_empty() => {
                let ptr = old.addr(address)?;
                stores.push((ptr, old.value(first, proof, ins.address)?));
                stores.push((ptr.add(8)?, old.value(second, proof, ins.address)?));
            }
            Effect::Flags { .. } if !abi.arm && i == 1 && super::access::mirrored_flags(ins) => {}
            _ => return None,
        }
    }
    let sp = state.sp(abi)?;
    state.stack.retain(|n, _| *n >= sp);
    for (ptr, value) in stores {
        proof.store(ptr, value, ins.address, state, sp)?;
    }
    Some(())
}

fn prove<'a>(
    ir: &FunctionIr,
    arm: bool,
    write: bool,
    resolve: impl Fn(u64) -> Option<(&'a str, Option<Helper>)>,
) -> Option<Proof> {
    let [block] = ir.blocks.as_slice() else {
        return None;
    };
    if block.start != ir.entry
        || !block.successors.is_empty()
        || ir.opaque_count != 0
        || block.instructions.len() > 64
    {
        return None;
    }
    let abi = Abi::new(arm);
    let entry = abi.entry();
    let mut state = entry.clone();
    if write {
        state.regs.insert(abi.args[0], Input(0));
        state.regs.insert(abi.args[1], Input(1));
    }
    let mut proof = Proof {
        write,
        ..Default::default()
    };
    let mut next = ir.entry;
    for (i, ins) in block.instructions.iter().enumerate() {
        if ins.address != next
            || ins.size == 0
            || ins.effects.is_empty()
            || ins.status == LiftStatus::Opaque
        {
            return None;
        }
        next = next.checked_add(u64::from(ins.size))?;
        match ins.effects.as_slice() {
            [Effect::AbiCall { .. }] => {
                let (name, helper) = resolve(abi.direct_call(ins)?)?;
                proof.call(&mut state, &abi, name, ins.address, helper)?;
            }
            _ if ins.status != LiftStatus::Exact => return None,
            [effect @ (Effect::Return { .. } | Effect::RegisterReturn { .. })] => {
                let valid = match effect {
                    Effect::Return { stack_pop_bytes: 0 } => !arm,
                    Effect::RegisterReturn {
                        target: Value::Read { location },
                    } => {
                        arm && matches!(location.as_ref(),
                        Location::Register { slice } if slice.root == "x30" && slice.bits == 64 && slice.low_bit == 0)
                    }
                    _ => false,
                };
                if !valid
                    || i + 1 != block.instructions.len()
                    || entry.regs.iter().any(|(r, v)| state.get(r) != Some(*v))
                {
                    return None;
                }
                proof.returned(&abi, &state)?;
                return Some(proof);
            }
            _ => transfer(&abi, &mut state, &mut proof, ins)?,
        }
    }
    None
}

fn unique<T>(mut values: impl Iterator<Item = T>) -> Option<T> {
    let item = values.next()?;
    values.next().is_none().then_some(item)
}

fn identifier(name: &str) -> bool {
    (1..=128).contains(&name.len())
        && name
            .bytes()
            .enumerate()
            .all(|(i, b)| b == b'_' || b.is_ascii_alphabetic() || (i > 0 && b.is_ascii_digit()))
}

fn link(
    proof: Proof,
    md: &ImageMetadata,
    class: &ObjcClass,
    ty: &SwiftType,
) -> Option<FieldAccess> {
    let offset = u32::try_from(proof.offset?).ok()?;
    let size = if proof.weak || proof.single_word() {
        8
    } else {
        16
    };
    let end = offset.checked_add(size)?;
    if offset < class.instance_start || end > class.instance_size {
        return None;
    }
    let field = unique(class.ivars.iter().filter(|f| {
        f.offset
            .is_some_and(|n| n < end && n.saturating_add(f.size) > offset)
    }))?;
    if field.offset != Some(offset)
        || md.meta.u32(field.offset_slot?)? != offset
        || field.size != size
        || field.alignment != 8
        || !identifier(&field.name)
        || class.ivars.iter().filter(|f| f.name == field.name).count() != 1
    {
        return None;
    }
    let prop = unique(ty.fields.iter().filter(|p| p.name == field.name))?;
    let t = prop.type_name.as_ref()?;
    if prop.indirect_case || (proof.write && !prop.is_var) || t.state != "swift" {
        return None;
    }
    let name = t.demangled.as_deref()?;
    if proof.weak {
        let inner = name
            .strip_prefix("weak Swift.Optional<")?
            .strip_suffix('>')?;
        if inner.len() > 512 || !inner.split('.').all(identifier) {
            return None;
        }
    } else if proof.single_word() {
        if !matches!(
            name,
            "Swift.Int" | "Swift.UInt" | "Swift.Int64" | "Swift.UInt64"
        ) {
            return None;
        }
    } else if proof.ownership_helper.is_some() {
        if !crate::demangle_swift::optional_native_function(&t.mangled, name) {
            return None;
        }
    } else if name != "Swift.String" {
        return None;
    }
    Some(FieldAccess {
        field: field.name.clone(),
        field_type: name.to_owned(),
        offset,
        size,
        access: if proof.write { "write" } else { "read" },
        weak: proof.weak,
        instructions: proof.instructions,
        calls: proof.calls,
        ownership_helper: proof.ownership_helper,
        method: None,
    })
}

pub(super) fn infer(
    image: &Image,
    md: &ImageMetadata,
    pc: u64,
    class: &ObjcClass,
    ty: &SwiftType,
    kind: &str,
) -> Option<FieldAccess> {
    let write = match kind {
        "getter" | "method" => false,
        "setter" => true,
        _ => return None,
    };
    if !class.swift
        || ty.kind != "class"
        || ty.generic
        || ty.status != MetaStatus::Complete
        || class.status != MetaStatus::Complete
        || !(md.meta.is_arm64() || md.meta.is_x86_64())
        || !image.is_executable_address(pc)
    {
        return None;
    }
    let method = unique(ty.vtable.iter().filter(|m| m.implementation == Some(pc)))?;
    if method.kind != kind || !method.instance || method.is_async {
        return None;
    }
    let table = image.macho_fixups()?;
    let pointers = pointer_source(&md.meta, Some(&table));
    if pointers.read_ptr(class.address.checked_add(64)?).target()? != ty.address {
        return None;
    }
    let graph = analyze_function(
        image,
        pc,
        Limits {
            max_instructions: 64,
            max_blocks: if kind == "method" { 4 } else { 1 },
        },
    )
    .ok()?;
    if graph.status != AnalysisStatus::Complete || graph.exception_cleanup.is_some() {
        return None;
    }
    let ir = ir::lift_function(&graph);
    if kind == "method" {
        let begin = |addr| runtime(image, md, &table, addr) == Some("_swift_beginAccess");
        if ir.blocks.len() == 1 {
            let (proof, value) = constant::infer(&ir, md.meta.is_arm64(), begin)?;
            return constant::link(proof, value, md, &table, class, ty);
        }
        let (proof, guard) = guarded::infer(&ir, md.meta.is_arm64(), begin)?;
        let mut hit = link(proof, md, class, ty)?;
        if hit.field_type != "Swift.Int" {
            return None;
        }
        hit.method = Some(Method::Guarded(guard));
        return Some(hit);
    }
    let proof = prove(&ir, md.meta.is_arm64(), write, |addr| {
        runtime(image, md, &table, addr)
            .map(|name| (name, None))
            .or_else(|| {
                let (name, helper) = optional_closure::resolve(image, md, &table, addr)?;
                Some((name, Some(helper)))
            })
    })?;
    link(proof, md, class, ty)
}

#[cfg(test)]
mod tests {
    use super::super::test_support::lift;
    use super::*;

    // Handwritten A64 operations, lifted by the same decoder as the product.
    // Calls are relative to their own PCs so edits can insert operations.
    const CALL: &str = "40000094";
    const GET: &[&str] = &[
        "80420091", "e1230091", "020080d2", "030080d2", CALL, // begin read
        "935241a9", "e00314aa", CALL, // ldp x19, x20, [x20, #16], retain x20
        "e00313aa", "e10314aa", // x0 = low, x1 = high
    ];
    const SET: &[&str] = &[
        "f30301aa", "f50300aa", // x19 = incoming high, x21 = incoming low
        "80420091", "e1230091", "22008052", "030080d2", CALL, "800e40f9", "954e01a9",
        CALL, // old high, store pair, release old high
    ];
    const WEAK_GET: &[&str] = &[
        "80c20091", "e1230091", "020080d2", "030080d2", CALL, "80c20091", CALL,
    ];
    const WEAK_SET: &[&str] = &[
        "f30300aa", "80c20091", "e1230091", "22008052", "030080d2", CALL, "80c20091", "e10313aa",
        CALL, "e00313aa", CALL,
    ];
    const WORD: &[&str] = &["_swift_beginAccess"];
    const READ: &[&str] = &["_swift_beginAccess", "_swift_bridgeObjectRetain"];
    const WRITE: &[&str] = &["_swift_beginAccess", "_swift_bridgeObjectRelease"];
    const LOAD: &[&str] = &["_swift_beginAccess", "_swift_weakLoadStrong"];
    const ASSIGN: &[&str] = &["_swift_beginAccess", "_swift_weakAssign", "_swift_release"];

    fn check(body: &[&str], write: bool, names: &[&str]) -> Option<Proof> {
        let mut code = vec!["ff4301d1", "f65702a9", "f44f03a9", "fd7b04a9"];
        code.extend_from_slice(body);
        code.extend(["fd7b44a9", "f44f43a9", "f65742a9", "ff430191", "c0035fd6"]);
        lifted(&code, true, write, names)
    }

    fn lifted(code: &[&str], arm: bool, write: bool, names: &[&str]) -> Option<Proof> {
        let mut calls = BTreeMap::new();
        let mut names = names.iter();
        let ir = lift(!arm, code);
        for ins in &ir.blocks[0].instructions {
            if let [
                Effect::AbiCall {
                    target: ControlTarget::Direct { address },
                    ..
                },
            ] = ins.effects.as_slice()
            {
                calls.insert(*address, names.next().copied().unwrap_or("unresolved"));
            }
        }
        assert_eq!(ir.opaque_count, 0, "{code:?}");
        prove(&ir, arm, write, |target| Some((*calls.get(&target)?, None)))
    }

    #[test]
    fn independent_x86_loads_require_both_return_registers() {
        // Use a different receiver displacement and a frame without rbp.
        let code = [
            "53",
            "4156",
            "4883ec18", // push rbx, push r14, sub rsp, 24
            "498d7d40",
            "4889e6",
            "31d2",
            "31c9",
            "e800010000", // beginAccess(self + 64, rsp, 0, 0)
            "498b5d40",
            "4d8b7548",
            "4c89f7",
            "e800010000", // load and retain high
            "4889d8",
            "4c89f2", // rax = rbx, rdx = r14
            "4883c418",
            "415e",
            "5b",
            "c3",
        ];
        let hit = lifted(&code, false, false, READ).unwrap();
        assert_eq!(hit.offset, Some(64));
        assert_eq!(hit.instructions.len(), 2);
        for (index, replacement) in [
            (3, "498d7e40"), // another receiver
            (9, "4d8b7540"), // read the same word twice
            (10, "4889df"),  // retain the low word
            (13, "4889da"),  // return the low word in rdx
            (13, "4489f2"),  // truncate the high word
        ] {
            let mut bad = code;
            bad[index] = replacement;
            assert!(lifted(&bad, false, false, READ).is_none(), "{index}");
        }
    }

    #[test]
    fn integer_access_uses_one_whole_word_and_the_original_input_or_result() {
        let mut get = GET[..5].to_vec();
        get.push("800a40f9"); // ldr x0, [x20, #16]
        assert_eq!(check(&get, false, WORD).unwrap().loads, [16]);
        get.push("e00314aa"); // return self instead
        assert!(check(&get, false, WORD).is_none());
        get[5] = "800e40f9"; // second word instead
        assert!(check(&get[..6], false, WORD).is_none());
        let mut set = SET[..7].to_vec();
        set.push("950a00f9"); // str x21, [x20, #16]
        assert_eq!(check(&set, true, WORD).unwrap().stores, [16]);
        set[7] = "930a00f9"; // wrong argument
        assert!(check(&set, true, WORD).is_none());
        set[7] = "950e00f9"; // wrong word
        assert!(check(&set, true, WORD).is_none());
        assert!(check(&SET[..9], true, WORD).is_none());
    }

    #[test]
    fn string_requires_both_words_and_the_correct_ownership_operation() {
        let get = check(GET, false, READ).unwrap();
        assert_eq!(get.loads, [16, 24]);
        assert_eq!(get.instructions, [0x1024]);
        let set = check(SET, true, WRITE).unwrap();
        assert_eq!(set.loads, [24]);
        assert_eq!(set.stores, [16, 24]);
        assert_eq!(set.instructions, [0x1030]);
        assert!(check(GET, false, WRITE).is_none());
        assert!(check(SET, true, READ).is_none());
        for (index, replacement) in [
            (0, "80c20091"), // begin access to a different field
            (1, "e1830091"), // scratch space overlaps register saves
            (2, "22008052"), // modify flag on a getter
            (5, "930a40f9"), // only one word
            (6, "e00313aa"), // retain low
            (8, "e00314aa"), // return high twice
            (9, "e10313aa"), // return low twice
        ] {
            let mut bad = GET.to_vec();
            bad[index] = replacement;
            assert!(check(&bad, false, READ).is_none(), "{index}");
        }
        for (index, replacement) in [
            (0, "f30300aa"), // both incoming words copied from x0
            (7, "800a40f9"), // release old low
            (8, "954e0029"), // partial pair store
            (8, "950a00f9"), // store only low
        ] {
            let mut bad = SET.to_vec();
            bad[index] = replacement;
            assert!(check(&bad, true, WRITE).is_none(), "{index}");
        }
        let mut extra = SET.to_vec();
        extra.insert(9, "950a00f9");
        assert!(check(&extra, true, WRITE).is_none());
    }

    #[test]
    fn weak_load_and_assign_need_exact_addresses_results_and_cleanup() {
        let get = check(WEAK_GET, false, LOAD).unwrap();
        assert!(get.weak);
        assert_eq!(get.offset, Some(48));
        assert_eq!(get.instructions, [0x1028]);
        let set = check(WEAK_SET, true, ASSIGN).unwrap();
        assert!(set.weak);
        assert_eq!(set.instructions, [0x1030]);
        let mut wrong = WEAK_GET.to_vec();
        wrong[5] = "80420091"; // weakLoadStrong on a different field
        assert!(check(&wrong, false, LOAD).is_none());
        let mut clobbered = WEAK_GET.to_vec();
        clobbered.push("e00314aa"); // return self
        assert!(check(&clobbered, false, LOAD).is_none());
        for (index, replacement) in [(6, "80420091"), (7, "e10314aa"), (9, "e00314aa")] {
            let mut bad = WEAK_SET.to_vec();
            bad[index] = replacement;
            assert!(check(&bad, true, ASSIGN).is_none(), "{index}");
        }
        assert!(check(&WEAK_SET[..9], true, ASSIGN).is_none());
        let mut extra = WEAK_SET.to_vec();
        extra.push(CALL);
        assert!(check(&extra, true, ASSIGN).is_none());
    }

    // Supply a directory containing the self-built <arch>/Inputs/{Pure,Mixed}
    // samples. Only parse them. No Swift program is run by this test.
    #[test]
    #[ignore = "requires compiled local TrailBook fixtures under ZWORD_SWIFT_PROJECTS"]
    fn trailbook_dual_architecture_regression() {
        let root = std::path::PathBuf::from(std::env::var_os("ZWORD_SWIFT_PROJECTS").unwrap());
        for arch in ["arm64", "x86_64"] {
            for variant in ["Pure", "Mixed"] {
                let path = root.join(arch).join("Inputs").join(variant);
                let image = Image::open(&path).unwrap();
                let md = crate::macho_meta_query::read_image(&image)
                    .unwrap()
                    .unwrap();
                let ty = md
                    .swift
                    .types
                    .iter()
                    .find(|t| t.qualified_name.as_deref() == Some("TrailBook.Board"))
                    .unwrap();
                let class = md
                    .objc
                    .classes
                    .iter()
                    .find(|c| c.name.as_deref() == Some("_TtC9TrailBook5Board"))
                    .unwrap();
                for (slot, name, offset, width, weak, access, calls) in [
                    (0, "title", 16, 16, false, "read", READ),
                    (1, "title", 16, 16, false, "write", WRITE),
                    (3, "budget", 32, 8, false, "read", WORD),
                    (4, "budget", 32, 8, false, "write", WORD),
                    (6, "delegate", 48, 8, true, "read", LOAD),
                    (7, "delegate", 48, 8, true, "write", ASSIGN),
                    (
                        9,
                        "onChange",
                        56,
                        16,
                        false,
                        "read",
                        &["_swift_beginAccess", "_swift_retain"][..],
                    ),
                    (
                        10,
                        "onChange",
                        56,
                        16,
                        false,
                        "write",
                        &["_swift_beginAccess", "_swift_release"][..],
                    ),
                ] {
                    let m = &ty.vtable[slot];
                    let pc = m.implementation.unwrap();
                    let run = |c: &ObjcClass, t: &SwiftType| infer(&image, &md, pc, c, t, m.kind);
                    let hit =
                        run(class, ty).unwrap_or_else(|| panic!("{arch} {variant} slot {slot}"));
                    assert_eq!(
                        (
                            hit.field.as_str(),
                            hit.offset,
                            hit.size,
                            hit.weak,
                            hit.access
                        ),
                        (name, offset, width, weak, access)
                    );
                    assert_eq!(hit.ownership_helper.is_some(), name == "onChange");
                    assert_eq!(
                        hit.field_type,
                        if name == "onChange" {
                            "Swift.Optional<@Swift.MainActor @Sendable () -> ()>"
                        } else if weak {
                            "weak Swift.Optional<TrailBook.Board>"
                        } else if width == 8 {
                            "Swift.Int"
                        } else {
                            "Swift.String"
                        }
                    );
                    assert_eq!(
                        hit.calls
                            .iter()
                            .map(|(_, n)| n.as_str())
                            .collect::<Vec<_>>(),
                        calls
                    );
                    assert_eq!(
                        hit.instructions.len(),
                        if width == 8 || arch == "arm64" { 1 } else { 2 }
                    );
                    let mut wrong = class.clone();
                    let i = wrong.ivars.iter().position(|v| v.name == name).unwrap();
                    wrong.ivars[i].offset_slot = wrong
                        .ivars
                        .iter()
                        .find(|v| v.name != name)
                        .unwrap()
                        .offset_slot;
                    assert!(run(&wrong, ty).is_none());
                    wrong.ivars[i] = class.ivars[i].clone();
                    wrong.ivars[i].size = width / 2;
                    assert!(run(&wrong, ty).is_none());
                    let mut wrong = ty.clone();
                    wrong
                        .fields
                        .iter_mut()
                        .find(|v| v.name == name)
                        .unwrap()
                        .type_name
                        .as_mut()
                        .unwrap()
                        .state = "swift_partial";
                    assert!(run(class, &wrong).is_none());
                }
                for slot in [2, 5, 8, 11] {
                    let m = &ty.vtable[slot];
                    assert!(
                        infer(&image, &md, m.implementation.unwrap(), class, ty, m.kind).is_none()
                    );
                }
            }
        }
    }
}
