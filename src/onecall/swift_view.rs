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

// Strip only complete annotations emitted after a call. Splitting at the
// first comment can hide the remainder of an expression or a second store.
fn statement(line: &str) -> Option<&str> {
    let line = match line.strip_suffix(" /* tail call */") {
        Some(tail) if tail.starts_with("return ") => tail,
        Some(_) => return None,
        None => line,
    };
    let text = line.strip_suffix(';')?;
    Some(
        text.strip_suffix(" /* arguments inferred */")
            .unwrap_or(text),
    )
}

fn binding(text: &str) -> Option<(&str, &str)> {
    let (name, rhs) = text.strip_prefix("uint64_t ")?.split_once(" = ")?;
    let index = name.strip_prefix('v')?;
    (!index.is_empty() && index.bytes().all(|c| c.is_ascii_digit())).then_some((name, rhs))
}

fn begin_access(text: &str, intel: bool) -> Option<(&str, u64)> {
    let args = text.strip_prefix("swift_beginAccess(")?.strip_suffix(')')?;
    let mut args = args.split(", ");
    let address = args.next()?;
    let buffer = args.next()?;
    if let Some(local) = buffer.strip_prefix('&') {
        if !identifier(local) {
            return None;
        }
    } else {
        number(buffer.strip_prefix(if intel { "rsp - " } else { "sp - " })?)?;
    }
    let mode = number(args.next()?)?;
    (number(args.next()?)? == 0 && args.next().is_none()).then_some((address, mode))
}

// Match the first argument of swift_beginAccess. On the Swift calling
// convention the self register is dedicated. ObjC uses an ordinary first
// argument, so require an exact ivar-offset slot and a single definition.
fn access<'a>(
    ctx: Context<'a>,
    lines: &[&str],
    intel: bool,
) -> Option<(&'a ObjcIvar, String, u64)> {
    let (pos, line) = unique(
        lines
            .iter()
            .enumerate()
            .filter(|(_, s)| statement(s).is_some_and(|s| s.contains("swift_beginAccess("))),
    )?;
    let text = statement(line)?;
    let (address, mode) = begin_access(binding(text).map_or(text, |(_, rhs)| rhs), intel)?;
    let ivar = if ctx.bridged {
        // bridge_append also checks that every other statement is accounted
        // for, including uniqueness of the address binding.
        let definition = lines[..pos].last()?;
        let (dest, source) = binding(statement(definition)?)?;
        if dest != address {
            return None;
        }
        let rhs = source.strip_prefix(if intel { "rdi + " } else { "x0 + " })?;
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

fn hex_offset(name: &str, prefix: &str) -> Option<u64> {
    let digits = name.strip_prefix(prefix)?;
    if !digits.bytes().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    u64::from_str_radix(digits, 16).ok()
}

// The native listing omits the implicit mutating receiver. Require a single
// contiguous String temporary, then read the result from that same storage.
// Frame locals count down, while offsets in a frame object count up. The
// function body does not include declarations that appeared before its header,
// so this check uses the actual load and reload operands.
fn string_temporary(low: &str, high: &str) -> Option<()> {
    if let (Some(a), Some(b)) = (low.strip_prefix("local_"), high.strip_prefix("local_")) {
        let low = u64::from_str_radix(a, 16).ok()?;
        let high = u64::from_str_radix(b, 16).ok()?;
        return (high.checked_add(8)? == low).then_some(());
    }
    let (base, a) = low.split_once('.')?;
    let (other, b) = high.split_once('.')?;
    hex_offset(base, "var_")?;
    (base == other && hex_offset(a, "field_")?.checked_add(8)? == hex_offset(b, "field_")?)
        .then_some(())
}

const FROM_OBJC: &str = "static_extension_in_Foundation_Swift_String__unconditionallyBridgeFromObjectiveC_Swift_Optional___C_NSString_Swift_String";
const TO_OBJC: &str = "_extension_in_Foundation_Swift_String__bridgeToObjectiveC___C_NSString";

// The printer can place frame declarations and an ivar-offset extern before
// the first value definition. Consume only complete, uninitialized declarations.
fn frame_declaration(line: &str) -> bool {
    let Some(text) = line.strip_suffix(';') else {
        return false;
    };
    if let Some(global) = text.strip_prefix("extern uint64_t ") {
        return hex_offset(global, "g_").is_some();
    }
    if let Some(locals) = text.strip_prefix("uint64_t ") {
        return locals
            .split(", ")
            .all(|s| hex_offset(s, "local_").is_some());
    }
    if let Some((ty, local)) = text.strip_prefix("struct ").and_then(|s| s.split_once(' ')) {
        return ty.starts_with("s_") && identifier(ty) && hex_offset(local, "var_").is_some();
    }
    false
}

fn bridge_append(lines: &[&str], address: &str, field: &str, intel: bool) -> Option<String> {
    let [body @ .., "}"] = lines else { return None };
    let code = body
        .iter()
        .skip_while(|s| frame_declaration(s))
        .map(|s| statement(s))
        .collect::<Option<Vec<_>>>()?;
    let ops = code.as_slice();
    // Match whole statements, including ARC calls. No unaccounted writes,
    // conditional calls, aliases spanning append or trailing statements.
    let [
        convert,
        offset,
        begin,
        setup @ ..,
        retain,
        append,
        release,
        reload,
        bridge,
        cleanup,
        ret,
    ] = ops
    else {
        return None;
    };
    let input = if intel { "rdx" } else { "x2" };
    let (arg, conversion) = binding(convert)?;
    // access() has already checked the unique definition against the ivar slot.
    if conversion != format!("{FROM_OBJC}({input})")
        || arg == address
        || binding(offset)?.0 != address
        || begin_access(begin, intel)? != (address, 0)
    {
        return None;
    }
    let low_load = format!("*(uint64_t*){address}");
    let high_load = format!("*(uint64_t*)({address} + 8)");
    let mut names = std::collections::BTreeSet::from([arg, address]);
    let (lo, hi, source) = match setup {
        [lo, hi] => (lo, hi, high_load.as_str()),
        [load, lo, hi] => {
            let (temp, rhs) = binding(load)?;
            if rhs != high_load || !names.insert(temp) {
                return None;
            }
            (lo, hi, temp)
        }
        _ => return None,
    };
    let (low, a) = lo.split_once(" = ")?;
    let (high, b) = hi.split_once(" = ")?;
    string_temporary(low, high)?;
    if a != low_load
        || b != source
        || *retain != format!("swift_bridgeObjectRetain({source})")
        || *append != format!("Swift_String_append_Swift_String({arg})")
        || !matches!(
            *release,
            "swift_bridgeObjectRelease()" | "swift_bridgeObjectRelease(/* unknown arguments */)"
        )
    {
        return None;
    }
    let (word, from) = binding(reload)?;
    let (result, call) = binding(bridge)?;
    if from != high
        || !names.insert(word)
        || !names.insert(result)
        || call != format!("{TO_OBJC}({low}, {word})")
        || *cleanup != format!("swift_bridgeObjectRelease({word})")
        || *ret != format!("return objc_autoreleaseReturnValue({result})")
    {
        return None;
    }
    Some(format!(
        "(_ arg1: String) -> String {{\n    return self.{field} + arg1\n}}"
    ))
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
        let code = bridge_append(&lines, &address, field, intel)?;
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

#[cfg(test)]
mod tests {
    use super::*;

    // Exercise both forms of frame storage independently of symbol spelling,
    // ivar slot and the particular variable numbers in the fixtures.
    fn listing(intel: bool) -> String {
        let (decl, input, pointer, buffer, setup, retained, release, low, high) = if intel {
            (
                "extern uint64_t g_1020;\nstruct s_42 var_60;",
                "rdx",
                "rdi + g_1020",
                "&var_60",
                "uint64_t v4 = *(uint64_t*)(v3 + 8);\nvar_60.field_20 = *(uint64_t*)v3;\nvar_60.field_28 = v4;",
                "v4",
                "",
                "var_60.field_20",
                "var_60.field_28",
            )
        } else {
            (
                "uint64_t local_38, local_30;",
                "x2",
                "x0 + *(uint64_t*)&direct_field_offset_for_Example_label /* 0x1020 */",
                "sp - 0x28",
                "local_38 = *(uint64_t*)v3;\nlocal_30 = *(uint64_t*)(v3 + 8);",
                "*(uint64_t*)(v3 + 8)",
                "/* unknown arguments */",
                "local_38",
                "local_30",
            )
        };
        format!(
            "{decl}\n\
             uint64_t v2 = {FROM_OBJC}({input}) /* arguments inferred */;\n\
             uint64_t v3 = {pointer};\n\
             swift_beginAccess(v3, {buffer}, 0, 0) /* arguments inferred */;\n\
             {setup}\n\
             swift_bridgeObjectRetain({retained}) /* arguments inferred */;\n\
             Swift_String_append_Swift_String(v2) /* arguments inferred */;\n\
             swift_bridgeObjectRelease({release});\n\
             uint64_t v5 = {high};\n\
             uint64_t v6 = {TO_OBJC}({low}, v5) /* arguments inferred */;\n\
             swift_bridgeObjectRelease(v5) /* arguments inferred */;\n\
             return objc_autoreleaseReturnValue(v6) /* arguments inferred */; /* tail call */\n}}"
        )
    }

    fn fold(body: &str, intel: bool) -> Option<String> {
        bridge_append(&body.lines().collect::<Vec<_>>(), "v3", "label", intel)
    }

    #[test]
    fn bridge_uses_the_same_string_temporary_across_append() {
        for intel in [false, true] {
            let body = listing(intel);
            assert!(
                fold(&body, intel)
                    .unwrap()
                    .contains("return self.label + arg1")
            );
            let (low, high) = if intel {
                ("var_60.field_20", "var_60.field_28")
            } else {
                ("local_38", "local_30")
            };
            for (before, after) in [
                (
                    format!("v5 = {high};"),
                    "v5 = *(uint64_t*)(v3 + 8);".to_owned(),
                ),
                (
                    format!("{TO_OBJC}({low}, v5)"),
                    format!("{TO_OBJC}({low}, v4)"),
                ),
                (
                    high.to_owned(),
                    if intel { "var_60.field_30" } else { "local_28" }.to_owned(),
                ),
            ] {
                let changed = body.replace(&before, &after);
                assert!(fold(&changed, intel).is_none(), "{changed}");
            }
        }
    }

    #[test]
    fn bridge_rejects_extra_effects_and_control_flow() {
        for intel in [false, true] {
            let body = listing(intel);
            for (before, after) in [
                (
                    "swift_bridgeObjectRetain(",
                    "*p = swift_bridgeObjectRetain(",
                ),
                (
                    "swift_bridgeObjectRetain(",
                    "swift_bridgeObjectRetain(side_effect(), ",
                ),
                (
                    "swift_bridgeObjectRelease(v5)",
                    "swift_bridgeObjectRelease(v5) /* note */; write()",
                ),
                ("Swift_String_append_", "if (flag) Swift_String_append_"),
                ("Swift_String_append_", "*p = Swift_String_append_"),
                ("append_Swift_String(v2)", "append_Swift_String(v3)"),
                ("swift_beginAccess(", "v3 = v3 + 8;\nswift_beginAccess("),
                ("return objc_", "side_effect();\nreturn objc_"),
                ("/* tail call */", "/* tail call */; *p = v6;"),
            ] {
                let changed = body.replace(before, after);
                assert!(fold(&changed, intel).is_none(), "{changed}");
            }
        }
    }

    #[test]
    fn bridge_rejects_effects_hidden_before_the_first_binding() {
        for intel in [false, true] {
            let body = listing(intel);
            for prefix in [
                "*p = 1;",
                "side_effect();",
                "if (flag) return 0;",
                "uint64_t local_18 = touch();",
                "uint64_t local_18, local_10 = 1;",
                "struct s_42 var_50; write();",
                "extern uint64_t g_1020; *p = swift_bridgeObjectRetain(v1);",
            ] {
                assert!(
                    fold(&format!("{prefix}\n{body}"), intel).is_none(),
                    "{prefix}"
                );
                let inserted =
                    body.replacen("uint64_t v2 =", &format!("{prefix}\nuint64_t v2 ="), 1);
                assert!(fold(&inserted, intel).is_none(), "{inserted}");
            }
        }
    }

    #[test]
    fn access_accepts_only_a_single_call_with_plain_operands() {
        let check = |s| begin_access(s, false);
        assert_eq!(
            check("swift_beginAccess(x20 + 32, sp - 0x28, 0, 0)"),
            Some(("x20 + 32", 0))
        );
        assert!(check("swift_beginAccess(x20 + 32, touch(), 0, 0)").is_none());
        assert!(check("swift_beginAccess(x20 + 32, sp - 0x28, 0, 0); write()").is_none());
        assert!(check("swift_beginAccess(x20 + 32, sp - 0x28, 0, g++)").is_none());
    }
}
