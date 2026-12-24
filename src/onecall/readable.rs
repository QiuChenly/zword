//! A second, line-aligned spelling of the native listing. Names are local to
//! this view. The artifact, its token columns and every source span stay intact.
mod callers;
mod evidence;
#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, BTreeSet};

use super::{Session, hex};
use crate::{
    decomp_store::{self, SavedDecompilation},
    decompile::{
        SourceLine, calls,
        hir::Function,
        library_types::{LibraryTypes, TypedName},
        pipeline::Output,
        provenance::Provenance,
        simplify, ssa_build,
        summary::ParamPlace,
        tokens::{EntityRef, Token, TokenKind},
    },
    ir::{self, CallConvention, FunctionIr},
    store,
};
use evidence::Uses;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

pub(super) const MAX_INSTRUCTIONS: usize = 1024;
const MAX_VIEW_BYTES: usize = 128 * 1024;

pub(super) fn view(
    session: &Session<'_>,
    index: Option<&super::FunctionIndex>,
    artifact: &SavedDecompilation,
    lines: &[SourceLine],
    kept: Option<&Output>,
    control: Option<&Provenance>,
    limit: usize,
) -> Option<Value> {
    if artifact.coverage.output_limited
        || artifact.coverage.rendered_opaque != 0
        || !lines
            .iter()
            .flat_map(|l| &l.tokens)
            .any(|t| t.kind == TokenKind::Param)
        || lines.iter().map(|line| line.text.len() + 1).sum::<usize>() > MAX_VIEW_BYTES
    {
        return None;
    }
    // A cached graph is loaded only by its pin. Never open another image,
    // look up an unpinned graph, or initiate a whole-image type search here.
    let saved;
    let provenance = match kept.and_then(|o| o.provenance.as_deref()).or(control) {
        Some(p) => p,
        None => {
            saved = decomp_store::read_provenance_for_evidence(
                session.root,
                session.binary_id,
                artifact.address,
                &artifact.artifact_id,
                2 * 1024 * 1024,
            )
            .ok()??;
            &saved
        }
    };
    let lifted;
    let ir = match kept {
        Some(output) => &output.ir,
        None => {
            let (graph, _) = store::load_function_graph(
                session.root,
                session.binary_id,
                artifact.address,
                Some(&artifact.graph_artifact_id),
                MAX_INSTRUCTIONS,
                MAX_INSTRUCTIONS,
            )
            .ok()?;
            if graph.format != "macho" || graph.exception_cleanup.is_some() {
                return None;
            }
            lifted = ir::lift_function_for_schema(&graph, artifact.ir_schema_version);
            &lifted
        }
    };
    if kept.is_some_and(|o| o.before_unwind_parts.is_some()) || session.out_of_budget() {
        return None;
    }
    let mut view = render(
        lines,
        ir,
        provenance,
        artifact.library_types.as_ref(),
        limit,
    )?;
    if let Some(index) = index {
        callers::attach(session, index, provenance, &mut view);
    }
    (serde_json::to_vec(&view).ok()?.len() <= MAX_VIEW_BYTES).then_some(view)
}

fn render(
    lines: &[SourceLine],
    ir: &FunctionIr,
    provenance: &Provenance,
    types: Option<&LibraryTypes>,
    limit: usize,
) -> Option<Value> {
    let summary = provenance.summary.as_ref()?;
    let abi = summary.convention?;
    if !matches!(abi, CallConvention::SysvAmd64 | CallConvention::Aapcs64)
        || summary.entry != ir.entry
        || provenance.entry != ir.entry
        || summary.params.is_empty()
        || summary.mixed_parameter_classes()
    {
        return None;
    }
    // The saved SSA slot carries the emitter's provenance, not its values.
    // Build the same conservative local graph for fresh and cached replies.
    // Match registers by ABI name, never by IDs from another SSA build.
    let mut function = ssa_build::build(
        ir,
        &ssa_build::BuildOptions {
            call_results: true,
            ..Default::default()
        },
    )
    .ok()?
    .function;
    if simplify::run(&mut function, &Default::default())
        .limit
        .is_some()
    {
        return None;
    }
    let mut headers = lines.iter().enumerate().filter(|(_, line)| {
        line.source.is_none()
            && line.tokens.iter().any(|t| {
                t.kind == TokenKind::Function
                    && t.entity == Some(EntityRef::Address { address: ir.entry })
            })
    });
    let (header_index, header) = headers.next()?;
    if headers.next().is_some() {
        return None;
    }
    let declarations: Vec<_> = header
        .tokens
        .iter()
        .filter(|t| t.kind == TokenKind::Param)
        .collect();
    if declarations.len() != summary.params.len() {
        return None;
    }
    let mut names = Names::new(lines);
    let mut edits = Edits::default();
    let mut parameters = Vec::new();
    for (param, token) in summary.params.iter().zip(declarations) {
        let ParamPlace::Register(_) = param.place else {
            continue;
        };
        let original = spelling(header, token)?;
        let Some(slot) = calls::argument_registers(abi)
            .iter()
            .position(|&r| r == param.name)
        else {
            continue;
        };
        // A declaration may already have a name from its prototype.
        if original != param.name {
            continue;
        }
        let typing = types.and_then(|t| {
            t.variables
                .iter()
                .chain(&t.inferred)
                .find(|v| v.kind == "parameter" && v.name == original)
        });
        let conflict = types.and_then(|t| t.conflicts.iter().find(|c| c.name == original));
        let mut uses = Uses::collect(&function, ir, provenance, lines, original, abi);
        if conflict.is_none()
            && let Some(ty) = typing
        {
            uses.fields(lines, provenance, ty);
        }
        let role = if conflict.is_some()
            || param.confidence == crate::decompile::confidence::Confidence::Low
        {
            "arg"
        } else {
            uses.role(typing)
        };
        let name = names.reserve(role, slot + 1);
        let mut row = json!({"name": name, "register": original, "abi_slot": slot,
            "confidence": param.confidence, "role": role, "accesses": uses.accesses,
            "calls": uses.calls, "comparisons": uses.comparisons,
            "stored_values":uses.stored_values});
        if let Some(ty) = typing {
            row["type_evidence"] = json!(ty);
        }
        if let Some(conflict) = conflict {
            row["type_conflict"] = json!(conflict);
        }
        if role != "arg"
            && let Some((ty, replacements)) =
                double_pointer(lines, header_index, token, typing, &uses, &name, provenance)
        {
            row["display_type"] = json!(ty);
            edits.extend(replacements);
        }
        for (i, line) in lines.iter().enumerate() {
            for t in line.tokens.iter().filter(|t| t.kind == TokenKind::Param) {
                if spelling(line, t)? == original {
                    edits
                        .entry((i, t.start as usize))
                        .or_insert((end(t), name.clone()));
                }
            }
        }
        parameters.push(row);
    }
    if parameters.is_empty() {
        return None;
    }
    let locals = evidence::call_results(&function, provenance, lines, &mut names, &mut edits);
    let mut text = String::new();
    for (i, line) in lines.iter().enumerate() {
        let mut cursor = 0;
        for (&(_, start), (end, spelling)) in edits.range((i, 0)..=(i, usize::MAX)) {
            text.push_str(line.text.get(cursor..start)?);
            text.push_str(spelling);
            cursor = *end;
        }
        text.push_str(line.text.get(cursor..)?);
        text.push('\n');
        if text.len() > limit.min(MAX_VIEW_BYTES) {
            return None;
        }
    }
    let mut hash = Sha256::new();
    for line in lines {
        hash.update(line.text.as_bytes());
        hash.update(b"\n");
    }
    let view = json!({"text": text, "basis": "inferred", "abi": abi,
        "native_sha256": format!("{:x}", hash.finalize()),
        "parameters": parameters, "locals": locals,
        "note": "Display names describe local uses and ABI slots. Original token columns refer to the native listing. Call arity and source types may be unknown."});
    Some(view)
}

/// User types and annotations are applied between lookup and shaping. A
/// rename, comment or newly paged result must take precedence over this view.
pub(super) fn discard_if_rewritten(answer: &mut Value) {
    let Some(digest) = answer["readable_view"]["native_sha256"].as_str() else {
        return;
    };
    let changed = if let Some(text) = answer["pseudocode"].as_str() {
        format!("{:x}", Sha256::digest(text.as_bytes())) != digest
    } else {
        answer["lines"]
            .as_array()
            .is_none_or(|lines| lines.iter().any(|l| l.get("annotated_text").is_some()))
    };
    if (changed || answer["complete_text"] != true)
        && let Some(object) = answer.as_object_mut()
    {
        object.remove("readable_view");
    }
}

fn end(t: &Token) -> usize {
    t.start as usize + usize::from(t.len)
}
fn spelling<'a>(line: &'a SourceLine, token: &Token) -> Option<&'a str> {
    line.text.get(token.start as usize..end(token))
}

// Keep generated names distinct from *all* identifiers, including unmarked
// declarations and names in pre-existing structure definitions.
struct Names(BTreeSet<String>);
impl Names {
    fn new(lines: &[SourceLine]) -> Self {
        Self(
            lines
                .iter()
                .flat_map(|line| {
                    line.text
                        .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
                })
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .collect(),
        )
    }
    fn reserve(&mut self, stem: &str, position: usize) -> String {
        if stem != "arg" && self.0.insert(stem.to_owned()) {
            return stem.to_owned();
        }
        let mut suffix = position;
        loop {
            let name = format!("{stem}{suffix}");
            if self.0.insert(name.clone()) {
                return name;
            }
            suffix += 1;
        }
    }
}

// Replacements are byte ranges within one line. Never re-tokenize modified C.
type Edits = BTreeMap<(usize, usize), (usize, String)>;

/// Replace a machine-word load used as an address by a second star only
/// when *every* use agrees. Retain arbitrary real types and mixed-width
/// accesses, and never duplicate, drop or reorder a load or a store.
fn double_pointer(
    lines: &[SourceLine],
    header: usize,
    decl: &Token,
    typing: Option<&TypedName>,
    uses: &Uses,
    name: &str,
    provenance: &Provenance,
) -> Option<(String, Edits)> {
    let bits = uses.indirect_width()?;
    let h = lines.get(header)?;
    let original = spelling(h, decl)?;
    // Without an inferred parameter type the emitter spells the load as an
    // explicit word cast. Accept that form only for the plain ABI word and a
    // fully witnessed two-level access. Never override an existing scalar type.
    let (declared, load_op) = match typing {
        Some(ty)
            if ty.source == "inferred_from_use"
                && ty.ty == "uint64_t *"
                && ty.c_type == ty.ty
                && ty.name == original =>
        {
            ("uint64_t *", "*")
        }
        None if uses.calls.is_empty()
            && uses.comparisons.is_empty()
            && uses.stored_values.is_empty() =>
        {
            ("uint64_t ", "*(uint64_t*)")
        }
        _ => return None,
    };
    let before = h.text.get(..decl.start as usize)?.strip_suffix(declared)?;
    if !before.ends_with('(') && !before.ends_with(", ") {
        return None;
    }
    let display = format!("uint{bits}_t **");
    let mut edits = Edits::new();
    edits.insert(
        (header, before.len()),
        (decl.start as usize, display.clone()),
    );
    let cast = format!("*(uint{bits}_t*)");
    let mut seen = BTreeSet::new();
    for (i, line) in lines.iter().enumerate().filter(|(i, _)| *i != header) {
        for (j, t) in line.tokens.iter().enumerate() {
            if t.kind != TokenKind::Param || spelling(line, t)? != original {
                continue;
            }
            let prefix = line.text.get(..t.start as usize)?;
            let suffix = line.text.get(end(t)..)?;
            if uses.forwarded_here(line, t) {
                continue;
            }
            let [outer, inner] = line.tokens.get(j.checked_sub(2)?..j)? else {
                return None;
            };
            if inner.kind != TokenKind::Operator
                || outer.kind != TokenKind::Operator
                || spelling(line, outer)? != cast
                || spelling(line, inner)? != load_op
                || prefix.get(end(outer)..inner.start as usize) != Some("(")
                || end(inner) != t.start as usize
                || !suffix.starts_with(')')
                || outer.origin_truncated
                || inner.origin_truncated
            {
                return None;
            }
            let (load, access) = uses.match_origins(provenance, inner, outer)?;
            seen.extend([load, access]);
            edits.insert(
                (i, outer.start as usize),
                (t.start as usize, "**".to_owned()),
            );
            edits.insert((i, t.start as usize), (end(t) + 1, name.to_owned()));
        }
    }
    uses.covers(&seen).then_some((display, edits))
}
