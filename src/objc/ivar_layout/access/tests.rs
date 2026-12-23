use super::*;
use crate::macho_meta::{CPU_TYPE_ARM64, CPU_TYPE_X86_64, MetaSection, MetaStatus};
use crate::objc::{ClassTarget, MethodGroup, ivar_layout::encoded};

fn ivar(name: &str, raw: &str, offset: u32, size: u32, alignment: u32) -> ObjcIvar {
    ObjcIvar {
        name: name.into(),
        types: Some(raw.into()),
        decoded_type: crate::objc_types::decode(raw),
        storage: encoded(raw, size, alignment),
        offset_slot: None,
        offset: Some(offset),
        size,
        alignment,
    }
}

const TEXT: u64 = 0x1000;

// Clang -O2, Darwin LP64. An opaque ivar at +8, a record at +16 whose
// last member is a function pointer, and an ext_vector_type(3) at +48.
fn sample() -> ObjcClass {
    let instance = [
        ("callback", "^?16@0:8"),
        ("update:", "v24@0:8^?16"),
        ("readValue", "^?16@0:8"),
        ("store:", "v24@0:8^?16"),
        ("current", "16@0:8"),
        ("setValue:", "v32@0:816"),
    ]
    .into_iter()
    .enumerate()
    .map(|(i, (sel, types))| ObjcMethod {
        selector: sel.into(),
        types: Some(types.into()),
        extended_types: None,
        signature: crate::objc_types::method_signature(false, sel, types),
        property: None,
        backing_ivar: None,
        imp: Some(TEXT + 16 * i as u64),
    })
    .collect();
    ObjcClass {
        address: 0,
        name: None,
        superclass: ClassTarget::Null,
        metaclass: None,
        ro: None,
        ro_flags: 0,
        instance_start: 8,
        instance_size: 64,
        swift: false,
        root: false,
        relative_methods: true,
        status: MetaStatus::Complete,
        problems: vec![],
        methods: MethodGroup {
            instance,
            class: vec![],
        },
        ivars: vec![
            ivar("_handler", "^?", 8, 8, 8),
            ivar("state", r#"{?="n"s"count"S"live"B"p"^v"f"^?}"#, 16, 24, 8),
            ivar("_backing", "", 48, 16, 16),
        ],
        properties: vec![
            ObjcProperty {
                name: "target".into(),
                attributes: "T^?,N,GreadValue,Sstore:,V_handler".into(),
            },
            ObjcProperty {
                name: "value".into(),
                attributes: "T,N,Gcurrent,V_backing".into(),
            },
        ],
        class_properties: vec![],
        protocols: vec![],
    }
}

fn meta(intel: bool) -> MachoMeta {
    MachoMeta {
        cputype: if intel {
            CPU_TYPE_X86_64
        } else {
            CPU_TYPE_ARM64
        },
        sections: vec![MetaSection {
            name: "__text".into(),
            segment: "__TEXT".into(),
            address: TEXT,
            size: 96,
            flags: 0x8000_0000,
            data: None,
        }],
        ..Default::default()
    }
}

fn run(class: ObjcClass, intel: bool) -> ObjcClass {
    let mut objc = ObjcMetadata {
        classes: vec![class],
        ..Default::default()
    };
    let meta = meta(intel);
    let instructions: [[u8; 4]; 6] = if intel {
        [
            [0x48, 0x8b, 0x47, 32],
            [0x48, 0x89, 0x57, 32],
            [0x48, 0x8b, 0x47, 8],
            [0x48, 0x89, 0x57, 8],
            [0x0f, 0x28, 0x47, 48],
            [0x0f, 0x29, 0x47, 48],
        ]
    } else {
        [
            [0, 16, 0x40, 0xf9],
            [2, 16, 0, 0xf9],
            [0, 4, 0x40, 0xf9],
            [2, 4, 0, 0xf9],
            [0, 12, 0xc0, 0x3d],
            [0, 12, 0x80, 0x3d],
        ]
    };
    observe_getters(&mut objc, &meta, &|pc, n| {
        let mut bytes = Vec::new();
        if intel {
            bytes.extend([0x55, 0x48, 0x89, 0xe5]);
        }
        bytes.extend(instructions[((pc - TEXT) / 16) as usize]);
        if intel {
            bytes.extend([0x5d, 0xc3]);
        } else {
            bytes.extend([0xc0, 3, 0x5f, 0xd6]);
        }
        bytes.resize(n, 0);
        Some(bytes)
    });
    objc.classes.pop().unwrap()
}

#[test]
fn transfers_match_their_abi_and_member_not_their_name() {
    for intel in [true, false] {
        let class = run(sample(), intel);
        let ms = &class.methods.instance;
        assert!(ms.iter().all(|m| m.signature.is_none()));
        assert!(class.ivars.iter().all(|f| f.decoded_type.is_none()));
        let Some(Storage::AnonymousRecord { members }) = &class.ivars[1].storage else {
            panic!()
        };
        assert!(
            members[..4]
                .iter()
                .all(|m| m.getter.is_none() && m.setter.is_none())
        );
        assert_eq!(members[4].getter, ms[0].imp);
        assert_eq!(members[4].setter, ms[1].imp);
        assert!(ms[..2].iter().all(|m| m.backing_ivar.is_none()));
        for m in &ms[2..4] {
            assert_eq!(m.property.as_deref(), Some("target"));
            assert_eq!(m.backing_ivar.as_deref(), Some("_handler"));
        }
        for m in &ms[4..] {
            assert_eq!(m.property.as_deref(), Some("value"));
            assert_eq!(m.backing_ivar.as_deref(), Some("_backing"));
        }
        let Some(Storage::VectorRegister { getter, register }) = class.ivars[2].storage else {
            panic!()
        };
        assert_eq!(Some(getter), ms[4].imp);
        assert_eq!(register, if intel { "xmm0" } else { "q0" });
    }
}

#[test]
fn const_opaque_ivar_can_be_read_but_not_linked_to_a_store() {
    for attrs in [
        "T^?,R,N,GreadValue,V_handler",
        "Tr^?,R,N,GreadValue,V_handler",
        "T^?,N,GreadValue,Sstore:,V_handler",
    ] {
        let mut class = sample();
        class.ivars[0] = ivar("_handler", "r^?", 8, 8, 8);
        class.properties[0].attributes = attrs.into();
        let class = run(class, true);
        let ms = &class.methods.instance;
        assert_eq!(ms[2].backing_ivar.as_deref(), Some("_handler"));
        assert!(ms[3].backing_ivar.is_none());
        assert!(ms[2].signature.is_none());
        assert_eq!(class.ivars[0].types.as_deref(), Some("r^?"));
        assert!(class.ivars[0].decoded_type.is_none());
    }
}

#[test]
fn getter_without_explicit_backing_only_proves_transfer() {
    let mut class = sample();
    class.properties[1].attributes = "T,R,N,Gcurrent".into();
    let class = run(class, false);
    assert!(class.methods.instance[4].backing_ivar.is_none());
    assert!(class.ivars[2].storage.is_some());
}

#[test]
fn reject_layout_and_selector_conflicts() {
    for change in [
        (|c: &mut ObjcClass| c.instance_start = 56) as fn(&mut ObjcClass),
        |c| c.instance_size = 63,
        |c| c.ivars.push(ivar("overlap", "i", 60, 4, 4)),
        |c| c.ivars.push(ivar("other", "", 40, 16, 16)),
        |c| c.ivars.push(ivar("_backing", "i", 40, 4, 4)),
        |c| c.methods.instance[4].types = Some("f16@0:8".into()),
        |c| c.methods.instance[4].types = None,
        |c| c.methods.instance.push(c.methods.instance[4].clone()),
        |c| c.properties.push(c.properties[1].clone()),
        |c| c.properties[1].attributes = "T,N,Gcurrent,V_other".into(),
        |c| c.properties[1].attributes = "T,N,Gcurrent,V_backing,V_other".into(),
        |c| c.methods.instance[5].imp = Some(TEXT + 64 + 8),
        |c| c.swift = true,
    ] {
        let mut class = sample();
        change(&mut class);
        let class = run(class, true);
        assert!(class.ivars[2].storage.is_none());
        assert!(class.methods.instance[4].backing_ivar.is_none());
    }
}

#[test]
fn reject_pointer_type_confusion_and_missing_v_attribute() {
    let mut class = sample();
    class.properties[0].attributes = "T^?,N,GreadValue,Sstore:".into();
    class.methods.instance[0].types = Some("^v16@0:8".into());
    class.methods.instance[1].types = Some("v24@0:8@?16".into());
    let class = run(class, false);
    assert!(
        class.methods.instance[..4]
            .iter()
            .all(|m| m.backing_ivar.is_none())
    );
    let Some(Storage::AnonymousRecord { members }) = &class.ivars[1].storage else {
        panic!()
    };
    assert!(
        members
            .iter()
            .all(|m| m.getter.is_none() && m.setter.is_none())
    );
}

fn record_members(class: &ObjcClass) -> &[Member] {
    class
        .ivars
        .iter()
        .find_map(|f| match &f.storage {
            Some(Storage::AnonymousRecord { members }) => Some(members.as_slice()),
            _ => None,
        })
        .unwrap()
}

#[test]
fn malformed_property_cannot_fall_back_to_an_unbound_transfer() {
    for intel in [true, false] {
        for attrs in [
            "Gcallback,Supdate:,V_handler",
            "N,Gcallback,Supdate:,V_handler",
            "T^?,T^v,Gcallback,Supdate:",
            "T^?,Gcallback,Supdate:,V_handler",
        ] {
            let mut class = sample();
            class.properties.push(ObjcProperty {
                name: "action".into(),
                attributes: attrs.into(),
            });
            let class = run(class, intel);
            let member = &record_members(&class)[4];
            assert_eq!((member.getter, member.setter), (None, None), "{attrs}");
            assert_eq!(
                class.methods.instance[2].backing_ivar.as_deref(),
                Some("_handler")
            );
        }
    }
}

#[test]
fn direct_callback_requires_one_property_name_and_one_full_slot() {
    for intel in [true, false] {
        for change in [
            (|c: &mut ObjcClass| c.ivars[0].size = 4) as fn(&mut ObjcClass),
            |c| c.ivars[0].alignment = 4,
            |c| c.ivars.insert(0, ivar("empty", "", 8, 0, 1)),
            |c| c.ivars.push(ivar("empty", "", 8, 0, 1)),
            |c| c.ivars.push(ivar("_handler", "i", 40, 4, 4)),
            |c| c.properties[0].attributes = "T^?,T@?,GreadValue,Sstore:,V_handler".into(),
            |c| {
                c.properties.push(ObjcProperty {
                    name: "target".into(),
                    attributes: "T^?,Gother,SwriteOther:,V_other".into(),
                })
            },
        ] {
            let mut class = sample();
            change(&mut class);
            let class = run(class, intel);
            let ms = &class.methods.instance;
            assert!(
                ms[2..4]
                    .iter()
                    .all(|m| m.property.is_none() && m.backing_ivar.is_none())
            );
            let member = &record_members(&class)[4];
            assert_eq!((member.getter, member.setter), (ms[0].imp, ms[1].imp));
        }
    }
}

#[test]
fn record_access_requires_the_exact_encoded_member_and_width() {
    for intel in [true, false] {
        for change in [
            // Moving the base puts the transfer on the same-width void *.
            (|c: &mut ObjcClass| c.ivars[1].offset = Some(24)) as fn(&mut ObjcClass),
            |c| c.ivars[1].size = 20,
            |c| c.ivars.insert(1, ivar("empty", "", 16, 0, 1)),
            |c| c.ivars.push(ivar("overlap", "i", 36, 4, 4)),
            |c| c.ivars.push(ivar("state", "i", 40, 4, 4)),
            |c| c.ivars[1].types = Some(r#"{?="n"s"count"S"live"B"p"^?"f"^v}"#.into()),
            |c| {
                let Some(Storage::AnonymousRecord { members }) = &mut c.ivars[1].storage else {
                    panic!()
                };
                members[4].size = 4;
            },
        ] {
            let mut class = sample();
            change(&mut class);
            let class = run(class, intel);
            assert!(
                record_members(&class)
                    .iter()
                    .all(|m| m.getter.is_none() && m.setter.is_none())
            );
            assert_eq!(
                class.methods.instance[3].backing_ivar.as_deref(),
                Some("_handler")
            );
        }
    }
}

#[test]
fn adjacent_callbacks_use_the_exact_offset_and_respect_const() {
    for intel in [true, false] {
        for qualifier in ["", "r"] {
            let mut class = sample();
            let raw = format!(r#"{qualifier}{{?="f"^?"callback"^?"last"^?}}"#);
            class.ivars[1] = ivar("state", &raw, 16, 24, 8);
            let class = run(class, intel);
            let members = record_members(&class);
            assert!(
                members[..2]
                    .iter()
                    .all(|m| m.getter.is_none() && m.setter.is_none())
            );
            assert_eq!(members[2].getter, Some(TEXT));
            assert_eq!(members[2].setter, qualifier.is_empty().then_some(TEXT + 16));
        }
    }
}

#[test]
fn duplicate_selector_does_not_make_an_alias_the_only_reader() {
    for intel in [true, false] {
        let mut class = sample();
        let methods = &mut class.methods.instance;
        methods.push(methods[0].clone());
        let mut alias = methods[0].clone();
        alias.selector = "alias".into();
        methods.push(alias);
        let class = run(class, intel);
        let member = &record_members(&class)[4];
        assert_eq!(member.getter, None);
        assert_eq!(member.setter, class.methods.instance[1].imp);
    }
}

#[test]
fn partial_scan_cannot_establish_unique_access() {
    let mut methods = sample().methods.instance;
    methods.truncate(2);
    methods[1].selector = "another".into();
    methods[1].types = methods[0].types.clone();
    let read = |_, _| Some(vec![0, 16, 0x40, 0xf9, 0xc0, 3, 0x5f, 0xd6]);
    let mut meta = meta(false);
    let mut budget = 1;
    assert!(observe(&methods, &meta, &read, &mut budget).is_empty());
    assert_eq!(budget, 0);
    assert_eq!(
        observe(&methods, &meta, &read, &mut 2).get(&(32, PointerGet)),
        Some(&None)
    );
    meta.sections[0].size = 4;
    assert!(observe(&methods, &meta, &read, &mut 2).is_empty());
}

#[test]
fn vector_getter_must_return_the_loaded_value() {
    assert_eq!(
        VectorGet.offset(true, &[0x0f, 0x28, 0x47, 32, 0xc3]),
        Some(32)
    );
    assert_eq!(VectorGet.offset(true, &[0x0f, 0x28, 0x4f, 32, 0xc3]), None);
    assert_eq!(
        VectorGet.offset(false, &[0, 8, 0xc0, 0x3d, 0xc0, 3, 0x5f, 0xd6]),
        Some(32)
    );
    assert_eq!(
        VectorGet.offset(false, &[0, 8, 0x80, 0x3d, 0xc0, 3, 0x5f, 0xd6]),
        None
    );
}

#[test]
fn pointer_transfer_requires_self_width_register_and_return() {
    for bytes in [
        &[0x48, 0x8b, 0x46, 8, 0xc3][..],   // rsi
        &[0x8b, 0x47, 8, 0xc3],             // eax
        &[0x89, 0x57, 8, 0xc3],             // edx
        &[0x66, 0x89, 0x57, 8, 0xc3],       // dx
        &[0x48, 0x8b, 0x44, 0x0f, 8, 0xc3], // indexed by rcx
        &[0x48, 0x8b, 0x47, 8, 0x90, 0xc3],
        &[0x48, 0x89, 0x47, 8, 0xc3],    // writes rax
        &[0x48, 0x8b, 0x47, 0xf8, 0xc3], // negative displacement
    ] {
        assert_eq!(PointerGet.offset(true, bytes), None);
        assert_eq!(PointerSet.offset(true, bytes), None);
    }
    for ins in [
        0xf900_0401_u32,
        0xf900_0422,
        0xb900_0402,
        0xb940_0800,
        0xf940_0401,
    ] {
        let bytes = [ins.to_le_bytes(), 0xd65f_03c0_u32.to_le_bytes()].concat();
        assert_eq!(PointerGet.offset(false, &bytes), None);
        assert_eq!(PointerSet.offset(false, &bytes), None);
    }
}
