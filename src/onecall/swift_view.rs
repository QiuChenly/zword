//! A small, conservative source view for field-based method fragments. Match
//! the recovered operations as well as the linked type. Always retain the
//! original native listing, including calls omitted from the expression.
use crate::{
    objc::{ObjcClass, ObjcIvar},
    swift::SwiftType,
};
use serde::Serialize;

#[derive(Clone, Copy)]
pub(super) struct Context<'a> {
    pub class: &'a ObjcClass,
    pub ty: &'a SwiftType,
    pub bridged: bool,
}

#[derive(Serialize)]
pub(super) struct View<'a> {
    pub field: &'a str,
    pub field_type: &'a str,
    pub offset: u32,
    pub size: u32,
    pub basis: &'static str,
    pub expression: String,
}

fn identifier(name: &str) -> bool {
    name.len() <= 128
        && name.starts_with(|c: char| c == '_' || c.is_ascii_alphabetic())
        && name.bytes().all(|c| c == b'_' || c.is_ascii_alphanumeric())
}

fn unique<T>(mut it: impl Iterator<Item = T>) -> Option<T> {
    let first = it.next()?;
    it.next().is_none().then_some(first)
}

fn number(text: &str) -> Option<u64> {
    if let Some(hex) = text.strip_prefix("0x") {
        u64::from_str_radix(hex, 16).ok()
    } else {
        text.parse().ok()
    }
}

// Match the first argument of swift_beginAccess. On the Swift calling
// convention the self register is dedicated. ObjC uses an ordinary first
// argument, so require an exact ivar-offset slot and a single definition.
fn access<'a>(
    ctx: Context<'a>,
    lines: &[&str],
    intel: bool,
) -> Option<(&'a ObjcIvar, String, u64)> {
    let (pos, arguments) =
        unique(lines.iter().enumerate().filter_map(|(i, s)| {
            Some((i, s.split_once("swift_beginAccess(")?.1.split_once(')')?.0))
        }))?;
    let args: Vec<_> = arguments.split(", ").collect();
    let [address, _, mode, _] = args.as_slice() else {
        return None;
    };
    let mode = number(mode)?;
    let ivar = if ctx.bridged {
        if !identifier(address) {
            return None;
        }
        let assignment = format!("uint64_t {address} = ");
        let source = unique(
            lines[..pos]
                .iter()
                .filter_map(|l| l.strip_prefix(&assignment)),
        )?;
        let rhs = source
            .strip_prefix(if intel { "rdi + " } else { "x0 + " })?
            .strip_suffix(';')?;
        let hex = if let Some(global) = rhs.strip_prefix("g_") {
            global
        } else {
            let sym = rhs.strip_prefix("*(uint64_t*)&direct_field_offset_for_")?;
            let (symbol, addr) = sym.split_once(" /* 0x")?;
            if !identifier(symbol) {
                return None;
            }
            addr.strip_suffix(" */")?
        };
        let slot = u64::from_str_radix(hex, 16).ok()?;
        if lines
            .iter()
            .any(|l| l.starts_with(&format!("{address} = ")))
        {
            return None;
        }
        unique(
            ctx.class
                .ivars
                .iter()
                .filter(|v| v.offset_slot == Some(slot)),
        )?
    } else {
        let (base, distance) = address.split_once(" + ")?;
        if base != if intel { "r13" } else { "x20" } {
            return None;
        }
        let offset = u32::try_from(number(distance)?).ok()?;
        unique(ctx.class.ivars.iter().filter(|v| v.offset == Some(offset)))?
    };
    let offset = ivar.offset?;
    if offset < ctx.class.instance_start || offset.checked_add(ivar.size)? > ctx.class.instance_size
    {
        return None;
    }
    Some((ivar, address.to_string(), mode))
}

fn bridge_append(lines: &[&str], address: &str, field: &str, input: &str) -> Option<String> {
    // The String value is two words. Verify the receiver's two loads,
    // conversion of the selector argument, append and bridged return in order.
    let mut words = std::collections::BTreeMap::new();
    let mut append = false;
    let mut returned = false;
    let load = format!("*(uint64_t*){address}");
    let high = format!("*(uint64_t*)({address} + 8)");
    for line in lines {
        let statement = line.split(" /*").next()?.trim_end_matches(';');
        let (dest, rhs) = statement.split_once(" = ").unwrap_or(("", statement));
        let dest = dest.strip_prefix("uint64_t ").unwrap_or(dest);
        if statement == "}" {
            continue;
        }
        if returned {
            return None;
        }
        let value = if rhs == load {
            "low"
        } else if rhs == high {
            "high"
        } else if rhs
            == format!(
                "static_extension_in_Foundation_Swift_String__unconditionallyBridgeFromObjectiveC_Swift_Optional___C_NSString_Swift_String({input})"
            )
        {
            "input"
        } else if let Some(arg) = rhs
            .strip_prefix("Swift_String_append_Swift_String(")
            .and_then(|s| s.strip_suffix(')'))
        {
            if append
                || words.get(arg) != Some(&"input")
                || !words.values().any(|v| *v == "low")
                || !words.values().any(|v| *v == "high")
            {
                return None;
            }
            append = true;
            continue;
        } else if let Some(params) = rhs
            .strip_prefix("_extension_in_Foundation_Swift_String__bridgeToObjectiveC___C_NSString(")
        {
            let (a, b) = params.strip_suffix(')')?.split_once(", ")?;
            if !append || words.get(a) != Some(&"low") || words.get(b) != Some(&"high") {
                return None;
            }
            "result"
        } else if let Some(arg) = rhs
            .strip_prefix("return objc_autoreleaseReturnValue(")
            .and_then(|s| s.strip_suffix(')'))
        {
            if words.get(arg) != Some(&"result") {
                return None;
            }
            returned = true;
            continue;
        } else if let Some(value) = words.get(rhs) {
            *value
        } else if rhs.starts_with("swift_beginAccess(")
            || rhs.starts_with("swift_bridgeObjectRetain(")
            || rhs.starts_with("swift_bridgeObjectRelease(")
            || (dest.is_empty()
                && ["extern uint64_t ", "uint64_t ", "struct "]
                    .iter()
                    .any(|p| statement.starts_with(p))
                && !statement.contains('('))
            || (dest == address && rhs.contains(" + "))
        {
            continue;
        } else {
            return None;
        };
        if dest.is_empty() || dest.starts_with('*') || words.insert(dest, value).is_some() {
            return None;
        }
    }
    returned.then(|| format!("(_ arg1: String) -> String {{\n    return self.{field} + arg1\n}}"))
}

pub(super) fn infer<'a>(
    ctx: Context<'a>,
    intel: bool,
    method: &str,
    body: &str,
) -> Option<View<'a>> {
    if !ctx.class.swift || body.len() > 8192 || ctx.ty.generic {
        return None;
    }
    let name = method.strip_suffix(':').unwrap_or(method);
    if !identifier(name) {
        return None;
    }
    let mut all = body.lines().map(str::trim);
    all.find(|s| s.ends_with(") {") && !s.starts_with("//"))?;
    let lines: Vec<_> = all
        .filter(|s| !s.is_empty() && !s.starts_with("//"))
        .collect();
    if lines.len() > 48
        || lines.last() != Some(&"}")
        || lines.iter().any(|s| s.contains("goto ") || s.contains('{'))
    {
        return None;
    }
    let (ivar, address, mode) = access(ctx, &lines, intel)?;
    let field = ivar.name.as_str();
    if !identifier(field) {
        return None;
    }
    let property = unique(ctx.ty.fields.iter().filter(|f| f.name == field))?;
    let field_type = property.type_name.as_ref()?.demangled.as_deref()?;
    if field_type.len() > 512 || field_type.chars().any(char::is_control) {
        return None;
    }
    let arg = if intel { "rdi" } else { "x0" };
    let offset = ivar.offset?;
    let load = format!("*(uint64_t*)({address})");
    let (basis, expression) = if ctx.bridged
        && method.ends_with(':')
        && field_type == "Swift.String"
        && ivar.size == 16
        && mode == 0
    {
        let code = bridge_append(&lines, &address, field, if intel { "rdx" } else { "x2" })?;
        (
            "objc_offset_slot_and_string_bridge",
            format!("func {name}{code}"),
        )
    } else if !ctx.bridged && field_type == "Swift.Int" && ivar.size == 8 {
        let code = match lines.as_slice() {
            [begin, ret, "}"]
                if method.starts_with("getter_")
                    && mode == 0
                    && begin.starts_with("swift_beginAccess(")
                    && *ret == format!("return {load};") =>
            {
                format!("func {name}() -> Int {{\n    return self.{field}\n}}")
            }
            [begin, store, ret, "}"]
                if method.starts_with("setter_")
                    && property.is_var
                    && mode == 1
                    && begin.contains("swift_beginAccess(")
                    && *store == format!("{load} = {arg};")
                    && begin.split_once(" = ").is_some_and(|(lhs, _)| {
                        lhs.strip_prefix("uint64_t ")
                            .is_some_and(|v| identifier(v) && *ret == format!("return {v};"))
                    }) =>
            {
                format!("func {name}(_ newValue: Int) {{\n    self.{field} = newValue\n}}")
            }
            [guard, begin, ret, "}"]
                if mode == 0
                    && begin.starts_with("swift_beginAccess(")
                    && (*guard == format!("if ((int64_t){arg} < 0) return 0;")
                        || *guard == format!("if (({arg} >> 63) & 1) return 0;"))
                    && *ret
                        == format!("return (int64_t){load} < (int64_t){arg} ? {load} : {arg};") =>
            {
                format!(
                    "func {name}(_ arg1: Int) -> Int {{\n    if arg1 < 0 {{ return 0 }}\n    return min(arg1, self.{field})\n}}"
                )
            }
            _ => return None,
        };
        ("swift_self_offset_and_integer_access", code)
    } else {
        return None;
    };
    Some(View {
        field,
        field_type,
        offset,
        size: ivar.size,
        basis,
        expression,
    })
}
