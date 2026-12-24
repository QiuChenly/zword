//! Relate entry values to their consumers. An argument location holding an
//! incoming value at a call is weaker evidence than a recovered argument.
use super::*;
use crate::{
    decompile::{
        hir::{ArgLoc, Op, Pred, RetLoc, Terminator, ValueId},
        provenance::StoredCall,
    },
    ir::BinaryOp,
};
use serde::Serialize;

pub(super) fn origin(f: &Function, id: ValueId) -> Option<u64> {
    let origin = f.value(id).origin;
    let [ix] = f.origins.members(origin) else {
        return None;
    };
    (!f.origins.truncated(origin)).then(|| f.insns[*ix as usize].address)
}

// A simplified comparison often cites both the flag-setting instruction and
// the branch. Link a single flag writer only, keeping the whole origin set.
fn comparison_site(f: &Function, ir: &FunctionIr, id: ValueId) -> Option<u64> {
    let source = f.value(id).origin;
    if f.origins.truncated(source) {
        return None;
    }
    if let Some(pc) = origin(f, id) {
        return Some(pc);
    }
    let mut writers = f.origins.members(source).iter().filter_map(|&ix| {
        let insn = f.insns.get(ix as usize)?;
        let raw = ir
            .blocks
            .get(insn.ir_block as usize)?
            .instructions
            .get(insn.ir_index as usize)?;
        (raw.address == insn.address
            && raw
                .effects
                .iter()
                .any(|effect| matches!(effect, ir::Effect::Flags { .. })))
        .then_some(raw.address)
    });
    let pc = writers.next()?;
    writers.next().is_none().then_some(pc)
}

fn cites(p: &Provenance, token: &Token, pc: u64) -> bool {
    !token.origin_truncated
        && p.members(token.origin).iter().any(|&i| {
            p.instructions
                .get(i as usize)
                .is_some_and(|&(address, _, _)| address == pc)
        })
}

fn incoming(f: &Function, id: ValueId, root: &str) -> bool {
    matches!(f.value(id).op, Op::LiveIn(var) if f.var_is(var, root))
}

// Low-lane reads provide useful evidence for comparisons and call arguments.
// A narrowed or extended address must never serve as the original pointer.
fn lane(f: &Function, mut id: ValueId, root: &str) -> Option<u16> {
    let mut bits = f.value(id).bits;
    for _ in 0..4 {
        match f.value(id).op {
            Op::Extract { lo: 0, v } | Op::Ext { v, signed: false } => id = v,
            _ => return incoming(f, id, root).then_some(bits),
        }
        bits = bits.min(f.value(id).bits);
    }
    None
}

fn base(f: &Function, addr: ValueId) -> (ValueId, i64) {
    if let Op::Bin(BinaryOp::Add, a, b) = f.value(addr).op {
        for (id, delta) in [(a, b), (b, a)] {
            if let Op::Const(n) = f.value(delta).op
                && f.value(delta).bits == 64
            {
                return (id, n.get() as i64);
            }
        }
    }
    (addr, 0)
}

#[derive(Serialize)]
pub(super) struct Access {
    #[serde(skip)]
    pc: Option<u64>,
    #[serde(skip)]
    via: Option<u64>,
    address: Option<String>,
    via_load: Option<String>,
    offset: i64,
    bits: u16,
    operation: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    field: Option<String>,
}

#[derive(Default)]
pub(super) struct Uses {
    pub accesses: Vec<Access>,
    pub comparisons: Vec<Value>,
    pub stored_values: Vec<Value>,
    pub calls: Vec<Value>,
    forwarded: BTreeSet<(u64, u32)>,
    equalities: BTreeSet<u128>,
}

// A parameter elsewhere on a call's line (for example in the guard) is
// not proof of forwarding. Accept only a simple argument list, corroborated
// by a call token at this site and a bare parameter in the very same slot.
fn shown_argument(
    line: &SourceLine,
    p: &Provenance,
    pc: u64,
    slot: usize,
    root: &str,
) -> Option<u32> {
    let target = line
        .tokens
        .iter()
        .find(|t| matches!(t.kind, TokenKind::Function | TokenKind::Import) && cites(p, t, pc))?;
    let after = line.text.get(end(target)..)?.strip_prefix('(')?;
    let (args, _) = after.split_once(')')?;
    if args.contains(['(', '"', '\'', '/', '[', ']']) {
        return None;
    }
    let mut start = end(target) + 1;
    let mut parts = args.split(',');
    for _ in 0..slot {
        start += parts.next()?.len() + 1;
    }
    let arg = parts.next()?;
    if arg.trim() != root {
        return None;
    }
    start += arg.len() - arg.trim_start().len();
    line.tokens
        .iter()
        .find(|t| {
            t.kind == TokenKind::Param
                && t.start as usize == start
                && spelling(line, t) == Some(root)
        })
        .map(|t| t.start)
}

impl Uses {
    pub(super) fn collect(
        f: &Function,
        ir: &FunctionIr,
        p: &Provenance,
        lines: &[SourceLine],
        root: &str,
        abi: CallConvention,
    ) -> Self {
        let mut uses = Self::default();
        let sites: BTreeMap<_, _> = p.calls.iter().map(|c| (c.address, c)).collect();
        let mut call = |address: u64, site: &crate::decompile::hir::CallSite| {
            let Some(c) = sites.get(&address) else { return };
            if c.convention != Some(abi) || site.convention != Some(abi) {
                return;
            }
            for arg in &site.args {
                let ArgLoc::Register(var) = arg.loc;
                let Some(position) = calls::argument_registers(abi)
                    .iter()
                    .position(|reg| f.var_is(var, reg))
                else {
                    continue;
                };
                let Some(bits) = lane(f, arg.value, root) else {
                    continue;
                };
                // A register can survive to an unknown-arity call by chance.
                // Require the printed argument and recovered arity as well.
                let mut shown = false;
                if position < usize::from(c.arguments) {
                    for line in lines {
                        if matches!(line.call_sites.as_slice(), [s] if s.source.address == address)
                            && let Some(start) = shown_argument(line, p, address, position, root)
                        {
                            uses.forwarded.insert((address, start));
                            shown = true;
                        }
                    }
                }
                uses.calls
                    .push(json!({"address": hex(address), "callee": c.name,
                    "target": c.target.map(hex), "abi_slot": position, "input_bits": bits,
                    "arity": c.arity, "use": if shown { "forwarded" } else { "live_at_call" }}));
            }
        };
        for (i, value) in f.values.iter().enumerate() {
            let id = i as ValueId;
            match value.op {
                Op::Load { addr, .. } | Op::Store { addr, .. } => {
                    if let Op::Store { v, .. } = value.op
                        && let Some(bits) = lane(f, v, root)
                        && let Some(pc) = origin(f, id)
                        && lines.iter().any(|line| {
                            line.tokens.iter().any(|t| {
                                matches!(t.kind, TokenKind::Field | TokenKind::Operator)
                                    && cites(p, t, pc)
                            })
                        })
                    {
                        uses.stored_values
                            .push(json!({"address":hex(pc), "input_bits":bits,
                            "write_bits":f.value(v).bits}));
                    }
                    let (pointer, offset) = base(f, addr);
                    let via = if incoming(f, pointer, root) {
                        None
                    } else if let Op::Load { addr: slot, .. } = f.value(pointer).op
                        && f.value(pointer).bits == 64
                        && incoming(f, slot, root)
                        && let Some(pc) = origin(f, pointer)
                    {
                        Some(pc)
                    } else {
                        continue;
                    };
                    let (operation, bits) = match value.op {
                        Op::Store { v, .. } => ("write", f.value(v).bits),
                        _ => ("read", value.bits),
                    };
                    let pc = origin(f, id);
                    uses.accesses.push(Access {
                        pc,
                        via,
                        address: pc.map(hex),
                        via_load: via.map(hex),
                        offset,
                        bits,
                        operation,
                        field: None,
                    });
                }
                Op::Cmp { a, b, pred } => {
                    for (v, k) in [(a, b), (b, a)] {
                        if let Some(bits) = lane(f, v, root)
                            && let Op::Const(n) = f.value(k).op
                        {
                            if matches!(pred, Pred::Eq | Pred::Ne) {
                                uses.equalities.insert(n.get());
                            }
                            let sources: Vec<_> = f
                                .origins
                                .members(value.origin)
                                .iter()
                                .filter_map(|&ix| f.insns.get(ix as usize).map(|i| hex(i.address)))
                                .collect();
                            uses.comparisons.push(
                                json!({"input_bits": bits, "constant": format!("{:#x}", n.get()),
                                "predicate": pred, "constant_on_left": k == a, "sources": sources,
                                "address":comparison_site(f,ir,id).map(hex),
                                "truncated": f.origins.truncated(value.origin)}),
                            );
                        }
                    }
                }
                Op::Call(ref site) => {
                    if let Some(pc) = origin(f, id) {
                        call(pc, site);
                    }
                }
                _ => {}
            }
        }
        for block in &f.blocks {
            if let Terminator::TailCall { site, .. } = &block.term
                && block.insn_count > 0
            {
                call(
                    f.insns[(block.first_insn + block.insn_count - 1) as usize].address,
                    site,
                );
            }
        }
        uses
    }

    /// Attach only the fields the native printer already identified. Matching
    /// the base token and the access origin keeps equal offsets on unrelated
    /// objects separate. Multiple memory effects at one instruction abstain.
    pub(super) fn fields(&mut self, lines: &[SourceLine], p: &Provenance, ty: &TypedName) {
        if !ty.ty.ends_with('*') || self.accesses.is_empty() {
            return;
        }
        for line in lines {
            for group in line.tokens.windows(3) {
                let [base, arrow, field] = group else {
                    continue;
                };
                if base.kind != TokenKind::Param
                    || arrow.kind != TokenKind::Operator
                    || field.kind != TokenKind::Field
                    || spelling(line, base) != Some(&ty.name)
                    || spelling(line, arrow) != Some("->")
                {
                    continue;
                }
                let mut matches = self
                    .accesses
                    .iter_mut()
                    .filter(|a| a.via.is_none() && a.pc.is_some_and(|pc| cites(p, field, pc)));
                if let Some(access) = matches.next()
                    && matches.next().is_none()
                    && let Some(name) = spelling(line, field)
                {
                    access.field = Some(name.to_owned());
                }
            }
        }
    }

    /// A role from a declaration must refer to the very argument that SSA
    /// tracks, at a call with a recovered prototype. Use the table's own name.
    fn prototype_role(&self, ty: &TypedName) -> Option<&'static str> {
        use crate::decompile::protos;
        let [via] = ty.via.as_slice() else {
            return None;
        };
        if !matches!(ty.source.as_str(), "built_in_table" | "symbol" | "imported") {
            return None;
        }
        let row = protos::lookup(protos::Family::Posix, None, via)?.prototype;
        for (slot, param) in row.params().enumerate() {
            let Some(name) = param.name else { continue };
            if ty.role != format!("argument {slot} ({name})")
                || name.len() > 40
                || !name.starts_with(|ch: char| ch.is_ascii_alphabetic())
                || !name.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')
                || !self.calls.iter().any(|c| {
                    c["use"] == "forwarded"
                        && c["arity"] == "prototype"
                        && c["abi_slot"] == slot
                        && c["callee"] == *via
                })
            {
                continue;
            }
            return Some(name);
        }
        None
    }

    pub(super) fn role(&self, ty: Option<&TypedName>) -> &'static str {
        if let Some(name) = ty.and_then(|t| self.prototype_role(t)) {
            return name;
        }
        if ty.is_some_and(|t| t.ty.starts_with("struct ") && t.ty.ends_with('*')) {
            return "record";
        }
        let read = self.accesses.iter().any(|a| a.operation == "read");
        let write = self.accesses.iter().any(|a| a.operation == "write");
        match (read, write) {
            (true, true)
                if self.indirect_width().is_some()
                    && self
                        .accesses
                        .iter()
                        .all(|a| a.via.is_none() || a.operation == "write") =>
            {
                "outputSlot"
            }
            (true, true) => "inout",
            (true, false) => "input",
            (false, true) => "output",
            _ if ty.is_some_and(|t| t.ty.ends_with('*')) => "ptr",
            _ if self.equalities.len() > 1 => "selector",
            _ if !self.comparisons.is_empty() => "checkedValue",
            _ if !self.stored_values.is_empty() => "storedValue",
            _ if !self.forwarded.is_empty() => "forwarded",
            _ => "arg",
        }
    }

    pub(super) fn indirect_width(&self) -> Option<u16> {
        let bits = self.accesses.iter().find(|a| a.via.is_some())?.bits;
        (matches!(bits, 8 | 16 | 32 | 64)
            && self.accesses.iter().all(|a| {
                a.offset == 0
                    && a.pc.is_some()
                    && if a.via.is_some() {
                        a.bits == bits
                    } else {
                        a.operation == "read" && a.bits == 64
                    }
            }))
        .then_some(bits)
    }

    pub(super) fn forwarded_here(&self, line: &SourceLine, token: &Token) -> bool {
        matches!(line.call_sites.as_slice(), [s] if self.forwarded.contains(&(s.source.address, token.start)))
    }

    pub(super) fn match_origins(
        &self,
        p: &Provenance,
        inner: &Token,
        outer: &Token,
    ) -> Option<(u64, u64)> {
        let mut pairs = self
            .accesses
            .iter()
            .filter_map(|a| Some((a.via?, a.pc?)))
            .filter(|&(a, b)| cites(p, inner, a) && cites(p, outer, b));
        let pair = pairs.next()?;
        pairs.next().is_none().then_some(pair)
    }

    pub(super) fn covers(&self, seen: &BTreeSet<u64>) -> bool {
        !seen.is_empty()
            && self
                .accesses
                .iter()
                .all(|a| a.pc.is_some_and(|pc| seen.contains(&pc)))
    }
}

// Only rename the assigned result of an actual call and an exact low-word
// copy. Keep the two variables separate, even when one is assigned back to
// the other after a branch. Local identity comes from the emitter's ID.
fn local(t: &Token) -> Option<u32> {
    match t.entity {
        Some(EntityRef::Variable { id }) if t.kind == TokenKind::Local => Some(id),
        _ => None,
    }
}

pub(super) fn call_results(
    f: &Function,
    p: &Provenance,
    lines: &[SourceLine],
    names: &mut Names,
    edits: &mut Edits,
) -> Vec<Value> {
    let mut results = BTreeMap::new();
    for (id, value) in f.values.iter().enumerate() {
        if let Op::CallResult {
            call,
            loc: RetLoc::Integer(_),
        } = value.op
            && let Some(pc) = origin(f, call)
        {
            results.insert(pc, id as ValueId);
        }
    }
    let mut renamed = BTreeMap::new();
    let mut evidence = Vec::new();
    for line in lines {
        let [site] = line.call_sites.as_slice() else {
            continue;
        };
        let pc = site.source.address;
        let Some(&result) = results.get(&pc) else {
            continue;
        };
        let Some(StoredCall { target, .. }) = p.calls.iter().find(|c| c.address == pc) else {
            continue;
        };
        let Some(pair) = line.tokens.windows(2).find(|w| {
            local(&w[0]).is_some()
                && matches!(w[1].kind, TokenKind::Function | TokenKind::Import)
                && cites(p, &w[0], pc)
                && cites(p, &w[1], pc)
                && line.text.get(end(&w[0])..w[1].start as usize) == Some(" = ")
        }) else {
            continue;
        };
        let var = local(&pair[0]).unwrap();
        if renamed.contains_key(&var) || spelling(line, &pair[0]) != Some(&format!("v{var}")) {
            continue;
        }
        let name = names.reserve("callResult", var as usize);
        evidence.push(
            json!({"variable": var, "name": name, "call": hex(pc), "target": target.map(hex)}),
        );
        renamed.insert(var, name);
        for copy in lines {
            let mut tokens = copy.tokens.iter().filter(|t| t.len > 0);
            let (Some(ty), Some(dst), Some(src), None) =
                (tokens.next(), tokens.next(), tokens.next(), tokens.next())
            else {
                continue;
            };
            let Some(other) = local(dst) else { continue };
            if ty.kind != TokenKind::Type
                || local(src) != Some(var)
                || renamed.contains_key(&other)
                || spelling(copy, dst) != Some(&format!("v{other}"))
                || copy.text.get(end(dst)..src.start as usize) != Some(" = ")
                || !cites(p, src, pc)
            {
                continue;
            }
            let Some(bits) = [8, 16, 32].into_iter().find(|&bits| {
                spelling(copy, ty) == Some(&format!("uint{bits}_t"))
                    && f.values.iter().any(|v| {
                        v.bits == bits && matches!(v.op, Op::Extract { lo: 0, v } if v == result)
                    })
            }) else {
                continue;
            };
            let low = names.reserve(&format!("resultLow{bits}"), other as usize);
            evidence.push(json!({"variable": other, "name": low, "low_bits": bits, "of": var}));
            renamed.insert(other, low);
        }
    }
    for (i, line) in lines.iter().enumerate() {
        for t in &line.tokens {
            if let Some(name) = local(t).and_then(|id| renamed.get(&id)) {
                edits.insert((i, t.start as usize), (end(t), name.clone()));
            }
        }
    }
    evidence
}
