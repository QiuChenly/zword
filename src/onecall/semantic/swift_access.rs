//! A slot is an association, not a source name. Require a unique method and
//! descriptor link, then verify actual register and storage effects.
use super::{ImageMetadata, Session, hex, swift_fields};
use crate::macho_meta::pointer_source;
use serde_json::{Value, json};
use std::{cell::OnceCell, collections::BTreeMap};

#[derive(Default)]
pub(in crate::onecall) struct Index {
    slots: BTreeMap<u64, Option<(usize, usize, usize)>>,
    names: OnceCell<BTreeMap<u64, String>>,
}
impl Index {
    // Project export uses assume_entry and may have no function index. Reuse
    // the bounded Mach-O symbol reader once per slice, after a proven hit.
    // Symbol spelling is for display only and never supplies a field identity.
    fn symbol(&self, image: &crate::image::Image, pc: u64) -> Option<&str> {
        self.names
            .get_or_init(|| {
                let Ok(Some(metadata)) = image.macho_discovery_metadata(250_000) else {
                    return BTreeMap::new();
                };
                metadata
                    .symbols
                    .entries
                    .into_iter()
                    .filter_map(|(address, symbol)| {
                        let name = symbol.name?;
                        (name.starts_with("_$s") && self.slots.get(&address)?.is_some())
                            .then_some((address, name))
                    })
                    .collect()
            })
            .get(&pc)
            .map(String::as_str)
    }
    fn build(md: &ImageMetadata, image: &crate::image::Image) -> Self {
        let Some(table) = image.macho_fixups() else {
            return Self::default();
        };
        let pointers = pointer_source(&md.meta, Some(&table));
        let mut classes = BTreeMap::new();
        for (i, c) in md.objc.classes.iter().enumerate().filter(|(_, c)| c.swift) {
            if let Some(addr) = c
                .address
                .checked_add(64)
                .and_then(|a| pointers.read_ptr(a).target())
            {
                classes
                    .entry(addr)
                    .and_modify(|v| *v = None)
                    .or_insert(Some(i));
            }
        }
        let mut index = Self::default();
        // Include all competing vtable entries in ambiguity checks.
        for (i, t) in md.swift.types.iter().enumerate() {
            for (j, method) in t.vtable.iter().enumerate() {
                let Some(pc) = method.implementation else {
                    continue;
                };
                if index.slots.len() >= 262_144 {
                    return Self::default();
                }
                let link = classes
                    .get(&t.address)
                    .copied()
                    .flatten()
                    .map(|k| (i, j, k));
                index
                    .slots
                    .entry(pc)
                    .and_modify(|v| *v = None)
                    .or_insert(link);
            }
        }
        for ty in &md.swift.types {
            for pc in ty.overrides.iter().filter_map(|m| m.implementation) {
                index.slots.remove(&pc);
            }
        }
        for c in &md.objc.classes {
            for imp in c
                .methods
                .instance
                .iter()
                .chain(&c.methods.class)
                .filter_map(|m| m.imp)
            {
                index.slots.remove(&imp);
            }
        }
        for c in &md.objc.categories {
            for imp in c
                .methods
                .instance
                .iter()
                .chain(&c.methods.class)
                .filter_map(|m| m.imp)
            {
                index.slots.remove(&imp);
            }
        }
        index
    }
}

pub(in crate::onecall) fn render(
    session: &Session<'_>,
    md: &ImageMetadata,
    pc: u64,
    raw: Option<&str>,
    limit: usize,
) -> Option<Value> {
    if session.out_of_budget() || md.swift.types.is_empty() {
        return None;
    }
    let (_, image) = session.image().ok()?.as_ref().ok()?;
    if image.is_dyld_cache_image() {
        return None;
    }
    let index = session.swift_slots.get_or_init(|| Index::build(md, image));
    let (ty, slot, owner) = index.slots.get(&pc).copied().flatten()?;
    let ty = md.swift.types.get(ty)?;
    let class = md.objc.classes.get(owner)?;
    let kind = ty.vtable.get(slot)?.kind;
    if session.out_of_budget() {
        return None;
    }
    let access = swift_fields::infer(image, md, pc, class, ty, kind)?;
    let runtime = super::super::import_view::line(class.name.as_deref()?)?;
    let owner =
        super::super::import_view::line(ty.qualified_name.as_deref().or(ty.name.as_deref())?)?;
    let field = &access.field;
    let field_type = if access.weak {
        let target = access
            .field_type
            .strip_prefix("weak Swift.Optional<")?
            .strip_suffix('>')?;
        format!("{target}?")
    } else {
        access.field_type.strip_prefix("Swift.")?.to_owned()
    };
    let name = format!("{owner}.{field}.{kind}");
    let expression = if access.access == "read" {
        format!("get {{ return self.{field} }}")
    } else {
        format!("set {{ self.{field} = newValue }}")
    };
    let mut text = format!("// {name} · {field_type}\n// Runtime class: {runtime}\n");
    let raw = raw.or_else(|| index.symbol(image, pc));
    if session.out_of_budget() {
        return None;
    }
    if let Some(raw) = raw {
        text.push_str(&format!(
            "// Original symbol: {}\n",
            super::super::import_view::line(raw)?
        ));
    }
    text.push_str(&format!(
        "// {} +{} · {} bytes · {pc:#x}\n{expression}\n",
        access.access, access.offset, access.size
    ));
    if text.len() > limit {
        return None;
    }
    let instructions: Vec<_> = access.instructions.iter().copied().map(hex).collect();
    let mut view = json!({"kind":"swift_accessor","basis":"swift_accessor_ir", "language":"swift", "owner":runtime,"display_owner":owner,
        "owner_address":hex(class.address), "swift_descriptor":hex(ty.address), "swift_class":true,"entry":hex(pc),"slot":slot,
        "name":name,"raw_name":raw,"expression":expression,"text":text, "field":field,"field_type":access.field_type,"size":access.size,"offset":access.offset,
        "field_access":{"field":field,"operation":access.access,"offset":access.offset,"size":access.size,"instruction":instructions.first()},
        "instructions":instructions,"calls":access.calls.iter().map(|(at,s)|json!({"instruction":hex(*at),"symbol":s})).collect::<Vec<_>>() });
    if let Some((site, helper)) = access.ownership_helper {
        view["ownership_helper"] = json!({"instruction":hex(site), "entry":hex(helper.entry),
            "nil_return":hex(helper.nil_return), "tail":hex(helper.tail), "target":hex(helper.target)});
    }
    Some(view)
}
