//! Present compiler-local types as RTTI evidence. A class typeinfo without
//! members is not evidence of an empty source class.
use crate::state::rows;
use serde_json::{Value, json};
use std::fmt::Write;

pub(crate) fn title(row: &Value) -> Option<String> {
    let c = &row["callable"];
    if c["kind"] != "local_closure" {
        return None;
    }
    Some(format!(
        "{} · λ{}",
        c["scope"].as_str()?,
        c["ordinal"].as_u64()?
    ))
}

pub(crate) fn evidence(class: &Value, address: &Value) -> Option<Value> {
    let name = class["name"].as_str()?;
    let callable = &class["callable"];
    let closure = title(class);
    if closure.is_none()
        && ["vtables", "constructors", "destructors", "methods", "bases"]
            .iter()
            .any(|k| !rows(&class[k]).is_empty())
    {
        return None;
    }
    let mut links = vec![];
    let mut text = String::new();
    let mut warnings = vec![];
    if let Some(title) = &closure {
        let _ = writeln!(text, "// Objective-C++ / C++ · {title}");
        let _ = writeln!(text, "// 编译器局部类型 · {name}");
        let wrappers = rows(&callable["wrappers"]);
        for wrapper in wrappers {
            let (Some(sig), Some(wrapper_name)) =
                (wrapper["signature"].as_str(), wrapper["name"].as_str())
            else {
                continue;
            };
            let _ = writeln!(
                text,
                "\n// std::function 包装器所需的调用签名\nusing Invocation = {sig};"
            );
            if let Some(addr) = wrapper["type_info"].as_str() {
                links.push(json!({"id":format!("class:{addr}:{wrapper_name}"),"address":addr,"kind":"class","name":wrapper_name,"detail":"查看 std::function 包装类型"}));
            }
        }
        warnings.push("闭包归属按编译器局部名称推断。捕获列表及函数体尚未验证。");
    } else {
        let _ = writeln!(
            text,
            "// RTTI · {name}\n// 只恢复到类型标识，成员和布局尚未确定。"
        );
        warnings.push("没有可验证的成员、基类或虚表记录。");
    }
    if let Some(raw) = class["raw_name"].as_str() {
        let _ = writeln!(text, "\n// 原始类型名 · {raw}");
    }
    if let Some(addr) = class["evidence"]["type_info"].as_str() {
        let _ = writeln!(text, "// type_info · {addr}");
    }
    Some(
        json!({"title":closure.as_deref().unwrap_or(name),"text":text,"address":address,"status":"partial","language":"cpp","related":links,"warnings":warnings}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn closure_has_context_and_no_invented_class_or_body() {
        let c = json!({"name":"-[Panel draw]::$_3","callable":{"kind":"local_closure","ordinal":3,"scope":"-[Panel draw]","wrappers":[{"name":"wrapper","signature":"void (Line const&)","type_info":"0x100"}]}});
        let v = evidence(&c, &Value::Null).unwrap();
        assert!(v["text"].as_str().unwrap().contains("void (Line const&)"));
        assert!(!v["text"].as_str().unwrap().contains("class "));
        assert_eq!(v["related"][0]["kind"], "class");
        assert_eq!(v["status"], "partial");
        assert!(evidence(&json!({"name":"Opaque","methods":[]}), &Value::Null).is_some());
        assert!(
            evidence(
                &json!({"name":"Panel","methods":[{"name":"draw"}]}),
                &Value::Null
            )
            .is_none()
        );
    }
}
