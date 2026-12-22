//! Read-time evidence. Do not change a pinned graph, its text or its ABI.
use crate::analysis::FunctionGraph;
use iced_x86::{Decoder, DecoderOptions, Mnemonic, OpKind, Register};
use serde_json::{Value, json};

/// A range bounded by the following start can include padding or detached
/// cleanup code. Report a substantial suffix without assigning it an owner.
pub(super) fn unreached_tail(graph: &FunctionGraph, size: u64) -> Option<Value> {
    let end = graph.entry.checked_add(size)?;
    let last = graph
        .blocks
        .iter()
        .flat_map(|b| &b.instructions)
        .filter(|i| (graph.entry..end).contains(&i.address))
        .filter_map(|i| i.address.checked_add(u64::from(i.size)))
        .max()?;
    let bytes = end.checked_sub(last)?;
    (bytes >= 16).then(||json!({
        "start": super::hex(last), "bytes": bytes,
        "note": "The graph ends before the next indexed start. This range may contain padding, data or detached code. Its ownership is unverified."
    }))
}

/// A move to memory establishes the width of a lane, never a source-language
/// type by itself. Only report live-in lanes in tiny store-only leaves.
pub(super) fn scalar_stores(graph: &FunctionGraph) -> Option<Value> {
    let [block] = graph.blocks.as_slice() else {
        return None;
    };
    if graph.format != "macho" || block.start != graph.entry || block.instructions.len() > 32 {
        return None;
    }
    let (last, body) = block.instructions.split_last()?;
    let mut lanes = [0u8; 8];
    let prefix = match graph.architecture.as_str() {
        "x86_64" if last.bytes.as_slice() == [0xc3] => {
            for r in body {
                let bytes = r.bytes.as_slice();
                if matches!(bytes, [0x55] | [0x48, 0x89, 0xe5] | [0x5d]) {
                    continue;
                }
                let i = Decoder::with_ip(64, bytes, r.address, DecoderOptions::NONE).decode();
                if i.len() != bytes.len()
                    || i.op0_kind() != OpKind::Memory
                    || i.op1_kind() != OpKind::Register
                {
                    return None;
                }
                let width = match i.mnemonic() {
                    Mnemonic::Mov => continue,
                    Mnemonic::Movss => 32,
                    Mnemonic::Movsd => 64,
                    _ => return None,
                };
                let ix = (i.op1_register() as usize).checked_sub(Register::XMM0 as usize)?;
                mark(&mut lanes, ix, width)?;
            }
            "xmm"
        }
        "aarch64" if last.bytes.as_slice() == [0xc0, 0x03, 0x5f, 0xd6] => {
            for r in body {
                let word = u32::from_le_bytes(r.bytes.as_slice().try_into().ok()?);
                // Unsigned immediate STR W/X/S/D. No other register writes.
                let width = match word & 0xffc0_0000 {
                    0xb900_0000 | 0xf900_0000 => continue,
                    0xbd00_0000 => 32,
                    0xfd00_0000 => 64,
                    _ => return None,
                };
                mark(&mut lanes, (word & 31) as usize, width)?;
            }
            "v"
        }
        _ => return None,
    };
    let inputs: Vec<_> = lanes
        .into_iter()
        .enumerate()
        .filter(|(_, width)| *width != 0)
        .map(|(i, width)| json!({"register":format!("{prefix}{i}"),"low_bits":width}))
        .collect();
    (!inputs.is_empty()).then(||json!({"lanes":inputs,"note":"Only the low bits are stored. The register width does not establish a float or integer source type."}))
}

fn mark(lanes: &mut [u8; 8], i: usize, bits: u8) -> Option<()> {
    let old = lanes.get_mut(i)?;
    if *old != 0 && *old != bits {
        return None;
    }
    *old = bits;
    Some(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decompile::system_float_values_tests::graph;
    #[test]
    fn reports_only_unmodified_entry_lanes() {
        for (isa, insn, ret, changed) in [
            (
                "x86_64",
                &[0xf3, 0x0f, 0x11, 0x07][..],
                &[0xc3][..],
                &[0x0f, 0x57, 0xc0][..],
            ),
            (
                "aarch64",
                &[0, 0, 0, 0xbd][..],
                &[0xc0, 0x03, 0x5f, 0xd6][..],
                &[0, 0x10, 0x2e, 0x1e][..],
            ),
        ] {
            let leaf = graph("macho", isa, 0x1000, &[(&[insn, ret], &[])]);
            assert_eq!(scalar_stores(&leaf).unwrap()["lanes"][0]["low_bits"], 32);
            assert_eq!(
                unreached_tail(&leaf, 32).unwrap()["bytes"],
                32 - insn.len() - ret.len()
            );
            assert!(unreached_tail(&leaf, 12).is_none());
            let other = graph("macho", isa, 0x1000, &[(&[changed, insn, ret], &[])]);
            assert!(scalar_stores(&other).is_none());
        }
    }
}
