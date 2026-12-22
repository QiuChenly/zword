//! Property metadata identifies selectors and sometimes storage. Code-level
//! accesses are separate evidence gathered by the semantic pass.
use super::{ObjcIvar, ObjcMethod, ObjcProperty};
use crate::objc_types;
use std::collections::BTreeMap;

struct Accessor<'a> {
    name: &'a str,
    encoding: &'a str,
    backing: Option<&'a str>,
    write: bool,
}

fn accessors(properties: &[ObjcProperty]) -> BTreeMap<String, Option<Accessor<'_>>> {
    let mut selectors = BTreeMap::new();
    for p in properties {
        let mut attrs = p.attributes.split(',');
        let Some(encoding) = attrs.next().and_then(|t| t.strip_prefix('T')) else {
            continue;
        };
        let Some((first, rest)) = p.name.split_at_checked(1) else {
            continue;
        };
        let (mut getter, mut setter, mut backing) = (None, None, None);
        let (mut readonly, mut invalid) = (false, false);
        for attr in attrs {
            if attr == "R" {
                readonly = true;
            }
            for (prefix, slot) in [('G', &mut getter), ('S', &mut setter), ('V', &mut backing)] {
                if let Some(value) = attr.strip_prefix(prefix) {
                    invalid |= value.is_empty() || slot.replace(value).is_some();
                }
            }
        }
        if invalid {
            continue;
        }
        let mut add = |selector: String, write: bool| {
            selectors
                .entry(selector)
                .and_modify(|a| *a = None)
                .or_insert(Some(Accessor {
                    name: &p.name,
                    encoding,
                    backing,
                    write,
                }));
        };
        let getter = getter.unwrap_or(&p.name);
        if !getter.contains(':') {
            add(getter.to_owned(), false);
        }
        if !readonly {
            let setter = setter
                .map(str::to_owned)
                .unwrap_or_else(|| format!("set{}{rest}:", first.to_ascii_uppercase()));
            if setter.len() > 1 && setter.ends_with(':') && setter.matches(':').count() == 1 {
                add(setter, true);
            }
        }
    }
    selectors
}

/// None denotes a class property, which cannot refer to instance storage.
pub(super) fn refine(
    properties: &[ObjcProperty],
    methods: &mut [ObjcMethod],
    instance: Option<(&[ObjcIvar], u32, u32)>,
) {
    if properties.is_empty() || methods.is_empty() {
        return;
    }
    let selectors = accessors(properties);
    let mut fields = BTreeMap::new();
    if let Some((ivars, start, end)) = instance {
        for f in ivars {
            let valid = f.size == 8
                && f.alignment == 8
                && f.offset.is_some_and(|n| {
                    n >= start && n % 8 == 0 && n.checked_add(8).is_some_and(|limit| limit <= end)
                });
            fields
                .entry(f.name.as_str())
                .and_modify(|slot| *slot = None)
                .or_insert(valid.then_some(f));
        }
    }
    let sign = if instance.is_some() { '-' } else { '+' };
    for method in methods {
        let Some(Some(a)) = selectors.get(&method.selector) else {
            continue;
        };
        let Some(ty) = objc_types::decode(a.encoding) else {
            continue;
        };
        let object = a.encoding.starts_with("@\"") && ty.ends_with('*');
        if !(object || matches!(a.encoding, "q" | "Q")) || ty.chars().any(char::is_control) {
            continue;
        }
        let Some(types) = method.types.as_deref().and_then(objc_types::method_types) else {
            continue;
        };
        let abi = if object { "id" } else { ty.as_str() };
        let matches = if a.write {
            types == ["void", "id", "SEL", abi]
        } else {
            types == [abi, "id", "SEL"]
        };
        if !matches {
            continue;
        }
        method.signature = Some(if a.write {
            format!("{sign} (void){}({ty})arg1", method.selector)
        } else {
            format!("{sign} ({ty}){}", method.selector)
        });
        method.property = Some(a.name.to_owned());
        method.backing_ivar = a
            .backing
            .and_then(|name| *fields.get(name)?)
            .filter(|f| f.types.as_deref() == Some(a.encoding))
            .map(|f| f.name.clone());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn method(name: &str, code: &str) -> ObjcMethod {
        ObjcMethod {
            selector: name.into(),
            types: Some(code.into()),
            extended_types: None,
            signature: None,
            property: None,
            backing_ivar: None,
            imp: None,
        }
    }
    fn field() -> ObjcIvar {
        ObjcIvar {
            name: "_label".into(),
            types: Some("@\"NSString\"".into()),
            decoded_type: Some("NSString *".into()),
            storage: None,
            offset: Some(16),
            offset_slot: None,
            size: 8,
            alignment: 8,
        }
    }
    #[test]
    fn accessor_evidence_preserves_runtime_encoding() {
        let property = ObjcProperty {
            name: "fileName".into(),
            attributes: "T@\"NSString\",&,V_label".into(),
        };
        let mut methods = [
            method("fileName", "@16@0:8"),
            method("setFileName:", "v24@0:8@16"),
            method("fileName", "q16@0:8"),
        ];
        refine(
            std::slice::from_ref(&property),
            &mut methods,
            Some((&[field()], 8, 24)),
        );
        assert_eq!(
            methods[0].signature.as_deref(),
            Some("- (NSString *)fileName")
        );
        assert_eq!(
            methods[1].signature.as_deref(),
            Some("- (void)setFileName:(NSString *)arg1")
        );
        assert_eq!(methods[0].types.as_deref(), Some("@16@0:8"));
        for m in &methods[..2] {
            assert_eq!(m.backing_ivar.as_deref(), Some("_label"));
        }
        assert!(methods[2].signature.is_none());
        let mut duplicate = [method("fileName", "@16@0:8")];
        refine(
            &[property.clone(), property],
            &mut duplicate,
            Some((&[field()], 8, 24)),
        );
        assert!(duplicate[0].signature.is_none());
    }
    #[test]
    fn selectors_do_not_prove_storage() {
        let mut wrong = field();
        wrong.types = Some("@\"NSArray\"".into());
        let p = ObjcProperty {
            name: "title".into(),
            attributes: "T@\"NSString\",Gcaption,R,V_label".into(),
        };
        for layout in [
            None,
            Some((&[wrong][..], 8, 24)),
            Some((&[field(), field()][..], 8, 24)),
            Some((&[field()][..], 8, 20)),
        ] {
            let mut ms = [
                method("caption", "@16@0:8"),
                method("setTitle:", "v24@0:8@16"),
            ];
            refine(std::slice::from_ref(&p), &mut ms, layout);
            assert_eq!(ms[0].property.as_deref(), Some("title"));
            assert!(ms[0].backing_ivar.is_none() && ms[1].property.is_none());
        }
        for attrs in ["T@\"NSString\",R", "T@\"NSString\",V_label,V_label"] {
            let mut ms = [method("label", "@16@0:8")];
            refine(
                &[ObjcProperty {
                    name: "label".into(),
                    attributes: attrs.into(),
                }],
                &mut ms,
                Some((&[field()], 8, 24)),
            );
            assert!(ms[0].backing_ivar.is_none());
        }
    }
}
