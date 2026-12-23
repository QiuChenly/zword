use super::*;
use crate::onecall::semantic::test_support::lift;
use std::collections::BTreeMap;

const CALL: &str = "40000094";
const CODE: &[&str] = &[
    "ff8301d1", "f65703a9", "f44f04a9", "fd7b05a9", "fd430191", // frame
    "f30300aa", "e00302aa", CALL, // save self, convert argument
    "f50300aa", "f60301aa", "08000090", "080140f9", "7302088b", // offset slot
    "e1630091", "e00313aa", "020080d2", "030080d2", CALL, // begin read
    "680240a9", "e88300a9", CALL, // load, store temporary, retain high
    "f4230091", "e00315aa", "e10316aa", CALL, // append into sp+8
    "e00316aa", CALL, "e0cf40a9", "e10313aa", CALL, // release and bridge result
    "f40300aa", "e00313aa", CALL, "e00314aa", // release result's high word
    "fd7b45a9", "f44f44a9", "f65743a9", "ff830191", "40000014",
];

const GET: &[&str] = &[
    "ff0301d1", "f44f02a9", "fd7b03a9", "fdc30091", // save x20, x19, fp, lr
    "08000090", "080140f9", "1300088b", // field address from receiver and slot
    "e1230091", "e00313aa", "020080d2", "030080d2", CALL, // begin read
    "744e40a9", "e00313aa", CALL, // ldp x20, x19, [x19], retain high
    "e00314aa", "e10313aa", CALL, // bridge both words
    "f40300aa", "e00313aa", CALL, "e00314aa", // release high, return saved object
    "fd7b43a9", "f44f42a9", "ff030191", "40000014",
];
const SET: &[&str] = &[
    "ff4301d1", "f65702a9", "f44f03a9", "fd7b04a9", "fd030191", "f30300aa", "e00302aa",
    CALL, // convert ObjC argument
    "f40300aa", "f50301aa", "08000090", "080140f9", "7302088b", "e1230091", "e00313aa", "22008052",
    "030080d2", CALL, // begin write
    "600640f9", "745600a9", CALL, // release old high after storing x20, x21
    "fd7b44a9", "f44f43a9", "f65742a9", "ff430191", "c0035fd6",
];

type Imports = BTreeMap<u64, (&'static str, &'static str)>;

fn sample(operation: Operation) -> (FunctionIr, Imports) {
    let (code, names): (_, &[&str]) = match operation {
        Operation::Get => (GET, &[BEGIN, RETAIN, TO, RELEASE, RETURN]),
        Operation::Set => (SET, &[FROM, BEGIN, RELEASE]),
        Operation::Append => (
            CODE,
            &[FROM, BEGIN, RETAIN, APPEND, RELEASE, TO, RELEASE, RETURN],
        ),
    };
    let mut ir = lift(false, code);
    let block = &mut ir.blocks[0];
    let mut imports = BTreeMap::new();
    for ins in &block.instructions {
        let target = match ins.effects.as_slice() {
            [
                Effect::Branch {
                    target: ControlTarget::Direct { address },
                    ..
                },
            ] => {
                block.successors.push(*address);
                *address
            }
            _ => match Abi::new(true).direct_call(ins) {
                Some(addr) => addr,
                None => continue,
            },
        };
        let symbol = names[imports.len()];
        imports.insert(target, (symbol, provider(symbol).unwrap()));
    }
    assert_eq!(imports.len(), names.len());
    (ir, imports)
}

#[test]
fn every_runtime_transfer_requires_the_right_symbol_and_provider() {
    for operation in [Operation::Append, Operation::Get, Operation::Set] {
        let (ir, imports) = sample(operation);
        let run = |replaced, offset| {
            prove(
                &ir,
                true,
                operation,
                |_| offset,
                |addr| {
                    let (symbol, lib) = imports.get(&addr).copied()?;
                    Some((symbol, if Some(addr) == replaced { "Other" } else { lib }))
                },
            )
        };
        let hit = run(None, Some(24)).unwrap();
        if operation == Operation::Set {
            assert_eq!(hit.field.loads, [32]);
            assert_eq!(hit.field.stores, [24, 32]);
            assert_eq!(hit.calls.len(), 3);
        } else {
            assert_eq!(hit.field.loads, [24, 32]);
            assert!(hit.field.stores.is_empty());
            assert_eq!(
                hit.calls.len(),
                if operation == Operation::Get { 5 } else { 8 }
            );
        }
        for pc in imports.keys() {
            assert!(run(Some(*pc), Some(24)).is_none());
        }
        assert!(run(None, None).is_none());
        assert!(run(None, Some(25)).is_none());
    }
}

#[test]
fn property_storage_is_optional_but_must_be_unambiguous() {
    assert_eq!(string_storage("T@\"NSString\",N,C"), Some(None));
    assert_eq!(
        string_storage("T@\"NSString\",V_title"),
        Some(Some("_title"))
    );
    for attrs in [
        "T@",
        "T@\"NSArray\"",
        "T@\"NSString\",V",
        "T@\"NSString\",Va,Vb",
    ] {
        assert_eq!(string_storage(attrs), None);
    }
}

fn reject_changes(operation: Operation, changes: &[(usize, &str)]) {
    let (ir, imports) = sample(operation);
    let run = |body: &FunctionIr| {
        prove(
            body,
            true,
            operation,
            |_| Some(24),
            |addr| imports.get(&addr).copied(),
        )
    };
    assert!(run(&ir).is_some());
    let mut incomplete = ir.clone();
    incomplete.blocks[0].instructions[0].status = crate::ir::LiftStatus::Partial;
    assert!(run(&incomplete).is_none());
    for &(index, op) in changes {
        let mut bad = ir.clone();
        bad.blocks[0].instructions[index].effects =
            lift(false, &[op]).blocks[0].instructions[0].effects.clone();
        assert!(run(&bad).is_none(), "instruction {index}, {op}");
    }
    let mut bad = ir;
    if operation == Operation::Set {
        bad.blocks[0].successors.push(0x4000);
    } else {
        bad.blocks[0].successors.clear();
    }
    assert!(run(&bad).is_none());
}

#[test]
fn getter_requires_the_original_pair_and_balanced_ownership() {
    reject_changes(
        Operation::Get,
        &[
            (9, "22008052"),  // write access
            (13, "e00314aa"), // retain low
            (16, "e10314aa"), // bridge low twice
            (19, "e00314aa"), // release the returned object
            (21, "e00313aa"), // return the old high word
            (21, "800200f9"), // extra store
        ],
    );
}

#[test]
fn setter_requires_both_new_words_and_release_of_previous_high() {
    reject_changes(
        Operation::Set,
        &[
            (6, "e00313aa"),  // convert the receiver
            (9, "f50300aa"),  // save the low word twice
            (15, "020080d2"), // read access
            (18, "600240f9"), // release the low word
            (18, "e00315aa"), // release the new high word
            (19, "740200f9"), // partial store
            (19, "745601a9"), // wrong field
            (19, "755200a9"), // swapped words
            (20, "1f2003d5"), // missing release
            (25, "a0035fd6"), // return via the wrong register
        ],
    );
}

#[test]
fn reject_swapped_words_aliases_missing_cleanup_and_extra_effects() {
    reject_changes(
        Operation::Append,
        &[
            (6, "e00313aa"),  // self instead of argument
            (18, "680640a9"), // second load into x1, lost retain argument
            (19, "e88301a9"), // alias the exclusivity buffer
            (21, "f4430091"), // inout points at the high word
            (22, "e00316aa"), // append high twice
            (25, "e00315aa"), // release converted low
            (28, "e10316aa"), // stale high instead of appended high
            (31, "e00316aa"), // release the original twice
            (32, "1f2003d5"), // missing cleanup
            (33, "e00313aa"), // wrong result
            (33, "800200f9"), // store through another object
            (34, "40000014"), // unrelated transfer before return
        ],
    );
}
