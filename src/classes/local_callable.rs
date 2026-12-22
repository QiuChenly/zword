//! Itanium local RTTI and libc++ callable wrappers. A wrapper's signature
//! describes the erased invocation, not the capture layout or operator body.
use super::{Class, ClassModel, Source};
use serde_json::{Value, json};

fn clang_closure<'a>(name: &'a str, raw: &str) -> Option<(&'a str, u32)> {
    let (scope, ordinal) = name.rsplit_once("::$_")?;
    if ordinal.is_empty()
        || !ordinal.bytes().all(|b| b.is_ascii_digit())
        || scope.chars().any(char::is_control)
    {
        return None;
    }
    let suffix = format!("$_{ordinal}");
    // Z <function encoding> E <source-name>. Require the exact final
    // component; a template containing a lambda is a distinct RTTI record.
    let local = raw
        .strip_prefix('Z')?
        .strip_suffix(&format!("E{}{suffix}", suffix.len()))?;
    if scope.starts_with('-') || scope.starts_with('+') {
        if !(scope.starts_with("-[") || scope.starts_with("+["))
            || !scope.ends_with(']')
            || local != format!("{}{scope}", scope.len())
        {
            return None;
        }
    } else if !scope.ends_with(')') || local.is_empty() {
        return None;
    }
    Some((scope, ordinal.parse().ok()?))
}

fn erased_signature<'a>(wrapper: &'a str, closure: &str) -> Option<&'a str> {
    let rest = wrapper
        .strip_prefix("std::__1::__function::__func<")?
        .strip_prefix(closure)?
        .strip_prefix(", std::__1::allocator<")?
        .strip_prefix(closure)?
        .strip_prefix(">, ")?
        .strip_suffix('>')?;
    (rest.contains('(') && rest.ends_with(')') && !rest.chars().any(char::is_control))
        .then_some(rest)
}

pub(super) fn describe(entry: &Class, detail: Option<&ClassModel>) -> Option<Value> {
    if entry.source != Source::ItaniumRtti || !entry.demangled {
        return None;
    }
    let (scope, ordinal) = clang_closure(&entry.name, entry.raw_name.as_deref()?)?;
    let mut value =
        json!({"kind":"local_closure", "scope":scope,"ordinal":ordinal,"inferred":true});
    if let Some(model) = detail {
        let references:Vec<_> = model.classes.iter().filter(|c|c.demangled && c.source==Source::ItaniumRtti)
            .filter_map(|c| {
                let signature=erased_signature(&c.name,&entry.name)?;
                Some(json!({"signature":signature,"name":c.name,"type_info":c.type_info.map(|a|format!("{a:#x}"))}))
            }).take(16).collect();
        value["wrappers"] = Value::Array(references);
    }
    Some(value)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn local_objcxx_context_and_callable_are_distinct() {
        let name = "-[Panel draw]::$_3";
        let raw = "Z13-[Panel draw]E3$_3";
        assert_eq!(clang_closure(name, raw), Some(("-[Panel draw]", 3)));
        assert!(clang_closure("-[Other draw]::$_3", raw).is_none());
        assert!(clang_closure(name, "Z13-[Panel draw]E3$_2").is_none());
        let wrapper = format!(
            "std::__1::__function::__func<{name}, std::__1::allocator<{name}>, void (Line const&)>"
        );
        assert!(clang_closure(&wrapper, raw).is_none());
        assert_eq!(erased_signature(&wrapper, name), Some("void (Line const&)"));
        assert!(erased_signature(&wrapper, "-[Panel draw]::$_4").is_none());
    }
}
