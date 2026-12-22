//! Display-only import declarations. Keep native text, token positions and
//! exported C unchanged. The function index supplies identity and provider.
use serde_json::{Value, json};

pub(super) fn line(s: &str) -> Option<&str> {
    (!s.is_empty()
        && s.len() <= 8192
        && !s.chars().any(|c| {
            c.is_control()
                || matches!(c,'\u{2028}'|'\u{2029}'|'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}')
        }))
    .then_some(s)
}

pub(super) fn describe(row: &Value, limit: usize) -> Option<Value> {
    if row["import_thunk"] != true {
        return None;
    }
    let raw = line(row["name"].as_str()?)?;
    let library = line(row["library"].as_str()?)?;
    let framework = library
        .split('/')
        .rev()
        .find_map(|s| s.strip_suffix(".framework"));
    let symbol = raw.strip_prefix("__Z").map(|rest| format!("_Z{rest}"));
    let (decoded, lang) = crate::symbols::demangle(symbol.as_deref().unwrap_or(raw))?;
    let lang = match lang {
        "swift" => "swift",
        s if s.starts_with("itanium") && !s.ends_with("name_only") => "cpp",
        _ => return None,
    };
    let display = if lang == "swift" {
        decoded.replace(".__allocating_init(", ".init(")
    } else {
        decoded.clone()
    };
    line(&display)?;
    let mut text = format!("// Import: {library}\n// Original symbol: {raw}\n");
    if let Some(pc) = row["address"].as_str().and_then(line) {
        text.push_str(&format!(
            "// Forwarding thunk at {pc}; arguments pass through unchanged\n"
        ));
    }
    text.push_str(&format!("{display}\n"));
    if text.len() > limit {
        return None;
    }
    Some(
        json!({"kind":"import_thunk","symbol":raw,"library":library,"framework":framework,"language":lang,"demangled":decoded,"signature":display,"text":text}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn framework_comes_from_the_loader_and_symbol_survives_verbatim() {
        let raw = "_$s10AppIntents0A14ShortcutPhraseV19StringInterpolationV15literalCapacity18interpolationCountAEyx_GSi_SitcfC";
        let mut row = json!({"name":raw,"address":"0x1234","import_thunk":true,"library":"/System/Library/Frameworks/AppIntents.framework/Versions/A/AppIntents"});
        let result = describe(&row, 4096).unwrap();
        assert_eq!(result["framework"], "AppIntents");
        assert_eq!(
            result["signature"],
            "AppIntents.AppShortcutPhrase.StringInterpolation.init(literalCapacity: Swift.Int, interpolationCount: Swift.Int) -> AppIntents.AppShortcutPhrase<A>.StringInterpolation"
        );
        assert!(
            result["text"]
                .as_str()
                .unwrap()
                .lines()
                .any(|s| s == format!("// Original symbol: {raw}"))
        );
        assert!(describe(&row, 16).is_none());
        row["library"] = json!("/usr/lib/libSupport.dylib");
        assert_eq!(describe(&row, 4096).unwrap()["framework"], Value::Null);
        row["import_thunk"] = json!(false);
        assert!(describe(&row, 4096).is_none());
    }
}
