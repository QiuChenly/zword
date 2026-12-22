//! Synthetic metadata and instruction streams. Nothing here is executed.
use super::*;
use crate::macho_fixups::{Fixup, FixupImport, FixupStatus, FixupTable, FixupTarget, decode_bytes};
use crate::macho_meta::{FixupPointers, MetaSection};
use crate::swift::{Parser, TypeName};

const CODE: u64 = 0x1000;
const STUB: u64 = 0x1800;
const GOT: u64 = 0x2000;
const CACHE: u64 = 0x3000;
const REF: u64 = 0x4000;

fn section(name: &str, address: u64, flags: u32, data: Vec<u8>) -> MetaSection {
    MetaSection {
        segment: if flags == 0 { "__DATA" } else { "__TEXT" }.into(),
        name: name.into(),
        address,
        size: data.len() as u64,
        flags,
        data: Some(data),
    }
}

fn bindings() -> FixupTable {
    let mut table = decode_bytes(&[]);
    table.status = FixupStatus::Complete;
    table.libraries = vec![CORE.into(), SYNC.into()];
    for (symbol, ordinal, weak) in [
        ("_swift_runtimeSupportsNoncopyableTypes", 1, true),
        ("_$sytN", 1, false),
        ("_$sSiN", 1, false),
        ("_$s15Synchronization5MutexVMa", 2, true),
    ] {
        let import = table.imports.len() as u32;
        table.imports.push(FixupImport {
            name: Some(symbol.into()),
            library_ordinal: ordinal,
            library: Some(table.libraries[ordinal as usize - 1].clone()),
            weak,
            addend: 0,
            record_offset: None,
            opcode_tables: 0,
        });
        table.fixups.push(Fixup {
            location: GOT + u64::from(import) * 8,
            width: 8,
            format: 0,
            target: FixupTarget::Bind { import, addend: 0 },
            auth: None,
        });
    }
    table
}

fn rip(code: &mut Vec<u8>, base: u64, op: &[u8], target: u64) {
    code.extend(op);
    let end = base + code.len() as u64 + 4;
    code.extend((target as i32 - end as i32).to_le_bytes());
}

fn intel_image() -> MachoMeta {
    let mut text = Vec::new();
    // The cmp ends one byte after the displacement, at the zero immediate.
    rip(&mut text, CODE, b"\x48\x83\x3d", GOT - 1);
    text.extend(b"\0\x74\x0d\x55\x48\x89\xe5\x31\xff");
    rip(&mut text, CODE, b"\xe8", CODE + 35);
    text.extend(b"\x5d\xc3");
    rip(&mut text, CODE, b"\x48\x8b\x05", GOT + 8);
    text.extend(b"\x48\x83\xc0\x08\xc3");
    assert_eq!(text.len(), 35);
    rip(&mut text, CODE, b"\x48\x8b\x05", CACHE);
    text.extend(b"\x48\x85\xc0\x74\x03\x31\xd2\xc3\x55\x48\x89\xe5");
    rip(&mut text, CODE, b"\x48\x8b\x35", GOT + 16);
    rip(&mut text, CODE, b"\xe8", STUB);
    text.extend(b"\x48\x85\xd2\x5d\x74\x01\xc3");
    rip(&mut text, CODE, b"\x48\x89\x05", CACHE);
    text.extend(b"\xeb\xdd");
    let mut stub = Vec::new();
    rip(&mut stub, STUB, b"\xff\x25", GOT + 24);
    let mut reference = vec![9];
    reference.extend((CODE as i32 - REF as i32 - 1).to_le_bytes());
    reference.push(0);
    MachoMeta {
        cputype: CPU_TYPE_X86_64,
        sections: vec![
            section("__text", CODE, 0x8000_0400, text),
            section("__stubs", STUB, 0x8000_0408, stub),
            section("__got", GOT, 0, vec![0; 32]),
            section("__data", CACHE, 0, vec![0; 16]),
            section("__swift5_typeref", REF, 0, reference),
        ],
        ..Default::default()
    }
}

fn arm_image() -> (MachoMeta, FixupTable) {
    let mut meta = intel_image();
    meta.cputype = CPU_TYPE_ARM64;
    let mut table = bindings();
    table.imports[2].name = Some("_$s15Synchronization5MutexVMn".into());
    table.imports[2].library_ordinal = 2;
    table.imports[2].library = Some(SYNC.into());
    table.imports[3].name = Some("_swift_getTypeByMangledNameInContext2".into());
    table.imports[3].library_ordinal = 1;
    table.imports[3].library = Some(CORE.into());
    let record = 0x5000_u64;
    let page = |addr: u64, reg: u32| {
        let n = ((addr - CODE) >> 12) as u32;
        0x9000_0000 | ((n & 3) << 29) | ((n >> 2) << 5) | reg
    };
    let words = |ws: &[u32]| ws.iter().flat_map(|w| w.to_le_bytes()).collect();
    let lookup = 0x9400_0000 | ((STUB - (CODE + 48 + 60)) / 4) as u32;
    let text = words(&[
        page(GOT, 8),
        0xf9400108,
        0xb40000c8,
        page(CACHE, 0),
        0x91000000,
        page(record, 1),
        0x91000021,
        0x14000005,
        page(GOT, 8),
        0xf9400508,
        0x91002100,
        0xd65f03c0,
        0xa9be4ff4,
        0xa9017bfd,
        0x910043fd,
        0xaa0003f3,
        0xf9400000,
        0x92400008,
        0xf100001f,
        0xfa401900,
        0x54000120,
        0xf9400029,
        0x9360fd28,
        0x8b29c020,
        0xaa0803e1,
        0xd2800002,
        0xd2800003,
        lookup,
        0xf9000260,
        0xa9417bfd,
        0xa8c24ff4,
        0xd65f03c0,
    ]);
    let stub = words(&[page(GOT, 16), 0xf9400e10, 0xd61f0200]);
    meta.sections[0] = section("__text", CODE, 0x8000_0400, text);
    meta.sections[1] = section("__stubs", STUB, 0x8000_0408, stub);
    let mut refs = meta.sections[4].data.take().unwrap();
    let name = REF + refs.len() as u64;
    refs.push(2);
    refs.extend(((GOT + 16) as i32 - name as i32 - 1).to_le_bytes());
    refs.extend(b"ySiG\0");
    meta.sections[4] = section("__swift5_typeref", REF, 0, refs);
    let mut payload = (name as i32 - record as i32).to_le_bytes().to_vec();
    payload.extend(9_u32.to_le_bytes());
    meta.sections.push(section("__const", record, 0, payload));
    (meta, table)
}

fn field(meta: &MachoMeta, table: &FixupTable) -> TypeName {
    let pointers = FixupPointers { meta, table };
    let read = |at, n| Some(meta.bytes(at, n)?.to_vec());
    let parser = Parser {
        meta,
        pointers: &pointers,
        read_code: Some(&read),
        accessor_budget: 1.into(),
        warnings: Default::default(),
        names: Default::default(),
        nesting: Default::default(),
        steps: Default::default(),
        symbolic_cut: Default::default(),
    };
    parser.type_name(REF).unwrap()
}

fn partial(ty: TypeName) {
    assert_eq!(ty.mangled, "\\x09{0x1000}");
    assert_eq!(ty.state, "swift_partial");
    assert!(ty.accessor.is_none() && ty.demangled.is_none());
}

#[test]
fn imported_argument_requires_an_exact_provider_and_unadjusted_pointer() {
    let meta = intel_image();
    let ty = field(&meta, &bindings());
    assert_eq!(
        ty.demangled.as_deref(),
        Some("Synchronization.Mutex<Swift.Int>")
    );
    let proof = ty.accessor.unwrap();
    assert_eq!(proof.type_ref, GOT + 16);
    assert_eq!(proof.helper, Some(CODE + 35));
    assert_eq!(proof.record, None);
    for i in 0..4 {
        let mut table = bindings();
        table.libraries.push("/tmp/Other.dylib".into());
        table.imports[i].library_ordinal = 3;
        table.imports[i].library = Some(table.libraries[2].clone());
        partial(field(&meta, &table));
        let mut table = bindings();
        table.fixups[i].width = 4;
        partial(field(&meta, &table));
        let mut table = bindings();
        table.imports[i].addend = -8;
        table.fixups[i].target = FixupTarget::Bind {
            import: i as u32,
            addend: 8,
        };
        partial(field(&meta, &table));
    }
    let mut table = bindings();
    table.status = FixupStatus::Partial;
    partial(field(&meta, &table));
}

#[test]
fn shared_accessor_proves_both_the_runtime_lookup_and_the_descriptor() {
    let (meta, table) = arm_image();
    let ty = field(&meta, &table);
    assert_eq!(
        ty.demangled.as_deref(),
        Some("Synchronization.Mutex<Swift.Int>")
    );
    assert_eq!(ty.accessor.unwrap().helper, Some(CODE + 48));
    for index in [2, 3] {
        let mut wrong = table.clone();
        wrong.libraries.push("/tmp/Other.dylib".into());
        wrong.imports[index].library_ordinal = 3;
        wrong.imports[index].library = Some(wrong.libraries[2].clone());
        partial(field(&meta, &wrong));
    }
    // Tail-call a different instruction, drop the link, or load only the
    // low word of the very same GOT slot in the stub.
    for (section, offset, word) in [
        (0_usize, 28_usize, 0x14000006_u32),
        (
            0,
            48 + 60,
            0x14000000 | ((STUB - CODE - 48 - 60) / 4) as u32,
        ),
        (1, 4, 0xb9401a10),
    ] {
        let mut wrong = meta.clone();
        wrong.sections[section].data.as_mut().unwrap()[offset..offset + 4]
            .copy_from_slice(&word.to_le_bytes());
        partial(field(&wrong, &table));
    }
    let mut wrong = meta.clone();
    wrong.sections[5].data.as_mut().unwrap()[4] = 8;
    partial(field(&wrong, &table));
}

#[test]
fn record_argument_requires_the_lookup_before_the_constructor() {
    let mut meta = intel_image();
    let mut table = bindings();
    table.imports[2].name = Some("_swift_getTypeByMangledNameInContextInMetadataState".into());
    let record = 0x5000_u64;
    let helper = CODE + 56;
    let lookup = helper + 61;
    let mut text = Vec::new();
    rip(&mut text, CODE, b"\x48\x83\x3d", GOT - 1);
    text.extend(b"\0\x74\x22\x55\x48\x89\xe5");
    rip(&mut text, CODE, b"\x48\x8d\x35", CACHE);
    rip(&mut text, CODE, b"\x48\x8d\x15", CACHE + 8);
    rip(&mut text, CODE, b"\x48\x8d\x0d", record);
    text.extend(b"\x31\xff");
    rip(&mut text, CODE, b"\xe8", helper);
    text.extend(b"\x5d\xc3");
    rip(&mut text, CODE, b"\x48\x8b\x05", GOT + 8);
    text.extend(b"\x48\x83\xc0\x08\xc3");
    assert_eq!(CODE + text.len() as u64, helper);
    text.extend(b"\x48\x8b\x06\x48\x85\xc0\x74\x03\x31\xd2\xc3\x55\x48\x89\xe5\x41\x56\x53");
    text.extend(b"\x49\x89\xf6\x48\x89\xfb\x48\x89\xd7\x48\x89\xce");
    rip(&mut text, CODE, b"\xe8", lookup);
    text.extend(b"\x48\x89\xdf\x48\x89\xc6");
    rip(&mut text, CODE, b"\xe8", STUB);
    text.extend(b"\x48\x85\xd2\x75\x05\x49\x89\x06\x31\xd2\x5b\x41\x5e\x5d\xc3");
    assert_eq!(CODE + text.len() as u64, lookup);
    text.extend(
        b"\x48\x8b\x07\x48\x85\xc0\x74\x05\x48\x83\xe0\xfe\xc3\x55\x48\x89\xe5\x53\x50\x48\x89\xfb",
    );
    text.extend(b"\x48\x8b\x16\x48\x63\xc2\x48\xc1\xfa\x20\x48\x01\xf0\xbf\xff\0\0\0\x48\x89\xc6\x31\xc9\x45\x31\xc0");
    rip(&mut text, CODE, b"\xe8", STUB + 6);
    text.extend(b"\x48\x83\xc8\x01\x48\x89\x03\x48\x83\xc4\x08\x5b\x5d\x48\x83\xe0\xfe\xc3");
    meta.sections[0] = section("__text", CODE, 0x8000_0400, text);
    let mut stubs = meta.sections[1].data.take().unwrap();
    rip(&mut stubs, STUB, b"\xff\x25", GOT + 16);
    meta.sections[1] = section("__stubs", STUB, 0x8000_0408, stubs);
    let mut refs = meta.sections[4].data.take().unwrap();
    let mut payload = (REF as i32 + refs.len() as i32 - record as i32)
        .to_le_bytes()
        .to_vec();
    refs.extend(b"SaySSG\0");
    payload.extend(6_u32.to_le_bytes());
    meta.sections[4] = section("__swift5_typeref", REF, 0, refs);
    meta.sections.push(section("__const", record, 0, payload));
    let ty = field(&meta, &table);
    assert_eq!(
        ty.demangled.as_deref(),
        Some("Synchronization.Mutex<Swift.Array<Swift.String>>")
    );
    assert_eq!(ty.accessor.unwrap().record, Some(record));
    let mut wrong = table.clone();
    wrong.imports[2].name = Some("_swift_getTypeByMangledNameInContext2".into());
    partial(field(&meta, &wrong));
    // Both LEAs must not forward the same cache, even if it is zeroed.
    let mut aliased = meta.clone();
    aliased.sections[0].data.as_mut().unwrap()[24..28]
        .copy_from_slice(&((CACHE - CODE - 28) as i32).to_le_bytes());
    partial(field(&aliased, &table));
    meta.sections[4].data.as_mut().unwrap()[11] = b'_';
    partial(field(&meta, &table));
}

#[test]
fn incomplete_arguments_never_become_field_types() {
    let meta = intel_image();
    for name in [
        "_$sSiMn",
        "_$sSiMa",
        "_$sxN",
        "_$sSHN",
        "_$sSaN",
        "_$sSDySiGN",
        "_$sSayxGN",
        "_$sSi_N",
        "_$s3Foo3BarVN",
    ] {
        let mut table = bindings();
        table.imports[2].name = Some(name.into());
        partial(field(&meta, &table));
    }
}

#[test]
fn a_nearby_call_or_an_unrelated_cache_is_not_a_proof() {
    // Displace the helper, the constructor, the store, or the stub's slot.
    for (section, offset, delta) in [
        (0_usize, 17_usize, 1_u8),
        (0, 35 + 27, 1),
        (0, 35 + 41, 8),
        (1, 2, 8),
        (3, 0, 1),
    ] {
        let mut meta = intel_image();
        let byte = &mut meta.sections[section].data.as_mut().unwrap()[offset];
        *byte = byte.wrapping_add(delta);
        partial(field(&meta, &bindings()));
    }
    let mut meta = intel_image();
    meta.sections[1].size -= 1;
    partial(field(&meta, &bindings()));
}
