//! Independent byte fixtures based on QMetaObjectPrivate revisions 7, 8,
//! 9, 10, 11 and 12. The macOS fixture additionally checks actual moc output.
use zword::macho_meta::{CPU_TYPE_X86_64, MachoMeta, MetaSection};
use zword::qt::recover;

#[path = "objc_builder.rs"]
mod objc_builder;

#[test]
fn pure_cpp_copies_only_requested_sections() {
    use objc_builder::{BASE, MachO};
    let mut m = MachO::new(CPU_TYPE_X86_64);
    m.section("__TEXT", "__const", 0x1000, 128, 0);
    m.section("__TEXT", "__cstring", 0x2000, 64, 0);
    m.section("__DATA_CONST", "__const", 0x4100, 64, 0);
    let bytes = m.finish();
    let mut read = |va: u64, len: usize| {
        let offset = va.checked_sub(BASE)? as usize;
        Some(bytes.get(offset..)?.get(..len)?.to_vec())
    };
    let ordinary = MachoMeta::parse(&bytes, &mut read).unwrap();
    assert!(ordinary.sections.iter().all(|s| s.data.is_none()));
    let qt = MachoMeta::parse_qt(&bytes, &mut read).unwrap();
    assert_eq!(qt.sections.iter().filter(|s| s.data.is_some()).count(), 2);
    assert!(qt.section("__cstring").unwrap().data.is_none());
}

fn section(segment: &str, name: &str, address: u64, bytes: Vec<u8>) -> MetaSection {
    MetaSection {
        segment: segment.into(),
        name: name.into(),
        address,
        size: bytes.len() as u64,
        flags: 0,
        data: Some(bytes),
    }
}

fn fixture(revision: u32) -> MachoMeta {
    let qt6 = revision >= 9;
    let names = [
        "Gallery::Gauge",
        "changed",
        "value",
        "paint",
        "Shade",
        "level",
    ];
    let stride = if qt6 { 8 } else { 24 };
    let mut raw = vec![0; stride * names.len()];
    for (i, s) in names.into_iter().enumerate() {
        let start = stride * i;
        let offset = raw.len();
        let first = if qt6 { offset as u32 } else { u32::MAX };
        raw[start..start + 4].copy_from_slice(&first.to_le_bytes());
        raw[start + 4..start + 8].copy_from_slice(&(s.len() as u32).to_le_bytes());
        if !qt6 {
            raw[start + 16..start + 24].copy_from_slice(&((offset - start) as i64).to_le_bytes());
        }
        raw.extend_from_slice(s.as_bytes());
        raw.push(0);
    }
    let params = if qt6 { 26 } else { 24 };
    let mut table = vec![revision, 0, 0, 0, 2, 14, 1, params + 6, 0, 0, 0, 0, 0, 1];
    table.extend([1, 1, params, 0, 6]);
    if qt6 {
        table.push(0);
    }
    table.extend([3, 1, params + 3, 0, 10]);
    if qt6 {
        table.push(1);
    }
    table.extend([43, 2, 2, 2, 0x8000_0004, 2]);
    table.extend([5, 2, if qt6 { 1 } else { 0x0040_0001 }, 0]);
    if qt6 {
        table.push(0);
    }
    table.push(0);
    let words = table.into_iter().flat_map(u32::to_le_bytes).collect();
    let obj = [0u64, 0x1000, 0x2000, 0x4000, 0, 0, 0]
        .into_iter()
        .flat_map(u64::to_le_bytes)
        .collect();
    let mut text = section("__TEXT", "__text", 0x4000, vec![0xc3]);
    text.flags = 0x8000_0000;
    MachoMeta {
        cputype: CPU_TYPE_X86_64,
        sections: vec![
            section("__TEXT", "__const", 0x1000, raw),
            section("__TEXT", "__const", 0x2000, words),
            section("__DATA_CONST", "__const", 0x3000, obj),
            text,
        ],
        ..Default::default()
    }
}

#[test]
fn qt5_and_qt6_use_distinct_string_and_property_tables() {
    for rev in 7..=12 {
        let report = recover(&fixture(rev), None);
        assert_eq!(report.classes.len(), 1, "revision {rev}");
        let c = &report.classes[0];
        assert_eq!(c.name, "Gallery::Gauge");
        assert_eq!(c.revision, rev);
        assert_eq!(c.dispatcher, Some(0x4000));
        assert_eq!(c.methods[0].kind, "signal");
        assert_eq!(c.methods[0].signature(), "changed(int)");
        assert_eq!(c.methods[1].kind, "slot");
        assert_eq!(c.methods[1].signature(), "paint(Shade)");
        assert_eq!(c.methods[1].arguments[0].name, "value");
        assert_eq!(c.properties[0].name, "level");
        assert_eq!(c.properties[0].notify_index, Some(0));
    }
}

#[test]
fn reject_bad_revisions_indices_strings_and_noncode_dispatchers() {
    for (section, offset, value) in [
        (1, 0, 6),
        (1, 0, 50),
        (1, 16, u32::MAX),
        (1, 20, 12),
        (1, 52, 3),
        (1, 56, 999),
        (1, 60, 1000),
        (1, 64, u32::MAX),
        (0, 0, 7),
        (0, 4, 4097),
        (0, 8, 0),
        (2, 24, 0x2000),
    ] {
        let mut meta = fixture(12);
        meta.sections[section].data.as_mut().unwrap()[offset..offset + 4]
            .copy_from_slice(&value.to_le_bytes());
        assert!(
            recover(&meta, None).classes.is_empty(),
            "{section} {offset} {value}"
        );
    }
    let mut old = fixture(8);
    old.sections[0].data.as_mut().unwrap()[16..24].copy_from_slice(&i64::MIN.to_le_bytes());
    assert!(recover(&old, None).classes.is_empty());
    let mut unavailable = fixture(12);
    unavailable.chained_fixups_unreadable = true;
    let report = recover(&unavailable, None);
    assert!(report.classes.is_empty() && !report.warnings.is_empty());
}
