//! Offline declaration lookup, independent of the loaded image. Type hints
//! never replace an instruction-derived fact. Read just one bounded shard.
use serde_json::{Value, json};
use std::{
    fs,
    io::{BufRead, BufReader, Read},
    path::{Path, PathBuf},
};

fn library_dir() -> Option<PathBuf> {
    std::env::var_os("HOME").map(|home| {
        PathBuf::from(home).join("Library/Application Support/dev.zword.studio/TypePacks")
    })
}

fn bucket(name: &str) -> u8 {
    name.bytes()
        .fold(0u8, |acc, b| acc.wrapping_mul(31).wrapping_add(b))
}

fn fallback(name: &str) -> Vec<Value> {
    let mut values = vec![];
    for line in include_str!("../../types/builtin.tsv").lines() {
        let fields: Vec<_> = line.split('\t').collect();
        if let [key, language, module, declaration, doc] = fields.as_slice()
            && *key == name
        {
            values.push(json!({"name":name,"language":language,"module":module,"declaration":declaration,"doc":doc,"origin":"Zword · 内置语法"}));
        }
    }
    for (n, line) in include_str!("../../types/minimal.h").lines().enumerate() {
        if line.starts_with("typedef ")
            && line
                .strip_suffix(';')
                .and_then(|s| s.split_whitespace().last())
                == Some(name)
        {
            values.push(json!({"name":name,"language":"C / C++","module":"Darwin LP64","declaration":line,"origin":format!("Zword · minimal.h:{}",n+1)}));
        }
    }
    values
}

fn identifier(s: &str) -> bool {
    s.starts_with(|c: char| c == '_' || c.is_ascii_alphabetic())
        && s.bytes().all(|c| c == b'_' || c.is_ascii_alphanumeric())
}

// The probes emit plain identifiers or one argument list of identifiers. Keep
// the separator as part of the qualifier, and only normalize delimiter spacing.
fn parse_query(input: &str) -> Option<(&str, String)> {
    let input = input.trim();
    if input.len() > 128 || input.chars().any(char::is_control) {
        return None;
    }
    let (head, args) = match input.split_once('<') {
        Some((head, rest)) => (head.trim_end(), Some(rest.strip_suffix('>')?)),
        None => (input, None),
    };
    let (qualifier, base) = match head.rfind([':', '.']) {
        Some(i) => head.split_at(i + 1),
        None => ("", head),
    };
    if !qualifier.is_empty() {
        let module = qualifier
            .strip_suffix("::")
            .or_else(|| qualifier.strip_suffix('.'))?;
        if !identifier(module) {
            return None;
        }
    }
    if !identifier(base) {
        return None;
    }
    let mut name = base.to_owned();
    if let Some(args) = args {
        let args: Vec<_> = args.split(',').map(str::trim).collect();
        if !args.iter().all(|arg| identifier(arg)) {
            return None;
        }
        name.push('<');
        name.push_str(&args.join(", "));
        name.push('>');
    }
    Some((qualifier, name))
}

fn module_matches(qualifier: &str, row: &Value, measured: bool) -> bool {
    let module = row["module"].as_str().unwrap_or_default();
    match qualifier {
        "" => true,
        "std::" => module == "libc++" && row["language"] == "C++",
        "__C." => !measured && matches!(row["language"].as_str(), Some("C" | "Objective-C")),
        _ => {
            qualifier.strip_suffix('.') == Some(module)
                || (!measured
                    && row["language"] == "C++"
                    && qualifier.strip_suffix("::") == Some(module))
        }
    }
}

// Validate the measurement as one record. Neither a name match nor an ABI
// match alone is evidence that another instantiation has the same layout.
fn layout_matches(row: &Value, name: &str, arch: &str, manifest: &Value) -> bool {
    if !matches!(arch, "arm64" | "x86_64")
        || row["arch"] != arch
        || !row["size"].as_u64().is_some_and(|n| n > 0)
        || !row["alignment"].as_u64().is_some_and(u64::is_power_of_two)
    {
        return false;
    }
    let module = row["module"].as_str().unwrap_or_default();
    let origin = row["origin"].as_str().unwrap_or_default();
    let (pack, declaration) = match (module, row["language"].as_str()) {
        ("Swift", Some("Swift")) => (
            origin.strip_suffix(" · swiftc MemoryLayout"),
            name.to_owned(),
        ),
        ("libc++", Some("C++")) => (
            origin.strip_suffix("/usr/include/c++/v1 · clang++ sizeof / alignof"),
            format!("std::{name}"),
        ),
        ("QtCore", Some("C++")) => (
            origin.strip_suffix(
                "/lib/QtCore.framework/Versions/A/Headers · clang++ sizeof / alignof",
            ),
            name.to_owned(),
        ),
        _ => return false,
    };
    let Some(pack) = pack else { return false };
    let valid_path = match pack.split('/').collect::<Vec<_>>().as_slice() {
        ["SDKs", "Apple", sdk] => {
            module != "QtCore" && sdk.starts_with("MacOSX") && sdk.ends_with(".sdk")
        }
        ["Libraries", "Qt", version, "macos"] => {
            module == "QtCore"
                && version.split('.').count() == 3
                && version
                    .split('.')
                    .all(|v| !v.is_empty() && v.bytes().all(|b| b.is_ascii_digit()))
        }
        _ => false,
    };
    if !valid_path || row["declaration"] != declaration {
        return false;
    }
    let modules = match manifest.get("packs") {
        Some(packs) if row["pack_id"] == pack => &packs[pack],
        None if row.get("pack_id").is_none() => &manifest["modules"],
        _ => return false,
    };
    modules
        .as_array()
        .is_some_and(|list| list.iter().any(|item| item == module))
}

fn current(dir: &Path) -> Option<(PathBuf, Value)> {
    let pointer = dir.join("current");
    if fs::symlink_metadata(&pointer).ok()?.len() > 100 {
        return None;
    }
    let id = fs::read_to_string(pointer).ok()?;
    if !id.starts_with("docs-")
        || !id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_')
    {
        return None;
    }
    let generation = dir.join(id);
    let manifest: Value = fs::File::open(generation.join("manifest.json"))
        .ok()
        .and_then(|file| serde_json::from_reader(BufReader::new(file.take(256 << 10))).ok())
        .unwrap_or_default();
    Some((generation, manifest))
}

pub fn packs() -> Vec<String> {
    let Some((_, manifest)) = library_dir().and_then(|dir| current(&dir)) else {
        return vec![];
    };
    let Some(packs) = manifest["packs"].as_object() else {
        return vec![];
    };
    let mut names: Vec<_> = packs
        .iter()
        .filter(|(id, modules)| {
            id.len() <= 256 && !id.chars().any(char::is_control) && modules.is_array()
        })
        .map(|(id, _)| id.clone())
        .collect();
    names.sort();
    names
}

fn records(
    dir: &Path,
    name: &str,
    arch: &str,
    qualifier: &str,
    selected: Option<&str>,
) -> Option<Vec<Value>> {
    let (generation, manifest) = current(dir)?;
    // Pack IDs are compared only with metadata. Never use an IPC value as a path.
    if let Some(pack) = selected {
        manifest["packs"].get(pack)?.as_array()?;
    }
    // Pre-pack_id indices stored measurements under the unspecialized name.
    // Only choose that shard for a legacy manifest. Never retry a failed
    // specialization as a declaration of the base type.
    let key = if manifest.get("packs").is_none() && manifest["modules"].is_array() {
        name.split_once('<').map_or(name, |(base, _)| base)
    } else {
        name
    };
    let shard = generation.join(format!("{:02x}.jsonl", bucket(key)));
    if !shard.symlink_metadata().ok()?.is_file() {
        return None;
    }
    let mut docs = vec![];
    let prefix = format!("{{\"name\":\"{key}\",");
    for line in BufReader::new(fs::File::open(shard).ok()?.take(16 << 20))
        .lines()
        .map_while(Result::ok)
    {
        if !line.starts_with(&prefix) || line.len() > 8192 {
            continue;
        }
        let Ok(mut v) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        if !["name", "language", "module", "declaration", "origin"]
            .iter()
            .all(|k| v[k].is_string())
            || v["name"] != key
        {
            continue;
        }
        if let Some(pack) = selected {
            let origin = v["origin"].as_str()?.strip_prefix(pack);
            if v["pack_id"] != pack
                || !origin.is_some_and(|s| s.starts_with('/') || s.starts_with(" · "))
                || !manifest["packs"][pack].as_array()?.contains(&v["module"])
            {
                continue;
            }
        }
        let measured = v.get("size").is_some() || v.get("alignment").is_some();
        if !module_matches(qualifier, &v, measured) {
            continue;
        }
        if measured {
            if !layout_matches(&v, name, arch, &manifest) {
                continue;
            }
            if key != name {
                v["name"] = json!(name);
            }
        } else if key != name
            || v["arch"]
                .as_str()
                .is_some_and(|target| target != arch && !(target == "arm64e" && arch == "arm64"))
        {
            continue;
        }
        docs.push(v);
        if docs.len() == 128 {
            break;
        }
    }
    docs.sort_by_key(|v| {
        let module = v["module"].as_str().unwrap_or_default();
        let rank = match module {
            "Swift" | "QtCore" | "libc++" | "Foundation" | "Synchronization" => 0,
            "Darwin" | "QtWidgets" | "QtGui" => 1,
            _ => 2,
        };
        let origin = v["origin"].as_str().unwrap_or_default();
        let decl = v["declaration"].as_str().unwrap_or_default();
        let definition = decl.starts_with("class ")
            || decl.starts_with("struct ")
            || decl.contains("public struct ")
            || decl.contains("public enum ")
            || decl.contains("public class ")
            || decl.starts_with("using ") && decl.contains(" = ")
            || decl.starts_with("@interface ") && decl.contains(" : ")
            || decl.starts_with("typedef ") && !decl.contains("(*");
        (
            v.get("size").is_none(),
            !origin.contains("/stdint.h:"),
            !definition,
            origin.contains("/private/"),
            rank,
            v["doc"].is_null(),
        )
    });
    docs.truncate(8);
    Some(docs)
}

pub fn lookup(input: &str, arch: &str, selected: Option<&str>) -> Vec<Value> {
    lookup_in(library_dir().as_deref(), input, arch, selected)
}

fn lookup_in(dir: Option<&Path>, input: &str, arch: &str, selected: Option<&str>) -> Vec<Value> {
    let Some((qualifier, name)) = parse_query(input) else {
        return vec![];
    };
    let arch = match arch {
        "aarch64" => "arm64",
        "x86-64" => "x86_64",
        v => v,
    };
    let minimal = if selected.is_none() && qualifier.is_empty() {
        fallback(&name)
    } else {
        vec![]
    };
    if minimal.iter().any(|v| v["module"] != "Darwin LP64") {
        return minimal;
    }
    dir.and_then(|p| records(p, &name, arch, qualifier, selected))
        .filter(|docs| !docs.is_empty())
        .unwrap_or(minimal)
}

#[cfg(test)]
mod tests {
    use super::*;
    const SDK: &str = "SDKs/Apple/MacOSX15.sdk";
    const QT: &str = "Libraries/Qt/6.8.1/macos";

    fn lookup_in(dir: Option<&Path>, input: &str, arch: &str) -> Vec<Value> {
        super::lookup_in(dir, input, arch, None)
    }
    fn lookup(input: &str, arch: &str) -> Vec<Value> {
        super::lookup(input, arch, None)
    }

    #[test]
    fn filter_pack_before_paging_and_do_not_fall_back_to_other_versions() {
        let newer = "SDKs/Apple/MacOSX16.sdk";
        let mut rows = vec![vector(); 130];
        let mut measured = vector();
        measured["pack_id"] = json!(newer);
        measured["origin"] = json!(format!(
            "{newer}/usr/include/c++/v1 · clang++ sizeof / alignof"
        ));
        rows.push(measured.clone());
        let mut manifest = manifest();
        manifest["packs"][newer] = json!(["libc++"]);
        rows.push(json!({"name":"Count", "pack_id":newer, "origin":format!("{SDK}/Count.h:1"), "module":"libc++","language":"C++","declaration":"using Count = int;"}));
        let dir = index(manifest, rows);
        let query = |name, pack| super::lookup_in(Some(dir.path()), name, "arm64", Some(pack));
        assert_eq!(query("std::vector<int>", newer), vec![measured]);
        assert!(query("std::vector<int>", QT).is_empty());
        assert!(query("std::vector<int>", "../unknown").is_empty());
        assert!(query("Count", newer).is_empty());
        assert!(query("uint64_t", QT).is_empty());
    }

    fn index(manifest: Value, rows: Vec<Value>) -> tempfile::TempDir {
        use std::io::Write;
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("docs-test");
        fs::create_dir(&dir).unwrap();
        fs::write(root.path().join("current"), "docs-test").unwrap();
        fs::write(dir.join("manifest.json"), manifest.to_string()).unwrap();
        for mut row in rows {
            // Keep the generator's name-first format with either serde map ordering.
            let name = row.as_object_mut().unwrap().remove("name").unwrap();
            let file = dir.join(format!("{:02x}.jsonl", bucket(name.as_str().unwrap())));
            let mut file = fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(file)
                .unwrap();
            writeln!(file, "{{\"name\":{name},{}", &row.to_string()[1..]).unwrap();
        }
        root
    }

    fn manifest() -> Value {
        json!({"packs": {(SDK): ["Swift", "libc++"], (QT): ["QtCore"]}})
    }

    fn vector() -> Value {
        json!({"name":"vector<int>", "language":"C++", "module":"libc++", "pack_id":SDK,
            "declaration":"std::vector<int>", "arch":"arm64", "size":24, "alignment":8,
            "origin":format!("{SDK}/usr/include/c++/v1 · clang++ sizeof / alignof")})
    }

    #[test]
    fn exact_instances_require_the_right_qualifier_and_architecture() {
        let swift = json!({"name":"Array<Int>", "language":"Swift", "module":"Swift", "pack_id":SDK,
            "declaration":"Array<Int>", "arch":"x86_64", "size":8, "alignment":8,
            "origin":format!("{SDK} · swiftc MemoryLayout")});
        let qt = json!({"name":"QMap<int, int>", "language":"C++", "module":"QtCore", "pack_id":QT,
            "declaration":"QMap<int, int>", "arch":"arm64", "size":8, "alignment":8,
            "origin":format!("{QT}/lib/QtCore.framework/Versions/A/Headers · clang++ sizeof / alignof")});
        let dir = index(manifest(), vec![vector(), swift, qt]);
        let find = |name, arch| lookup_in(Some(dir.path()), name, arch);
        assert_eq!(find("std::vector<int>", "aarch64"), vec![vector()]);
        assert_eq!(find("Swift.Array<Int>", "x86-64")[0]["size"], 8);
        assert_eq!(find("QMap <int,int>", "arm64")[0]["name"], "QMap<int, int>");
        for name in [
            "std::vector",
            "std::vector<bool>",
            "Other::vector<int>",
            "std.vector<int>",
            "__C.vector<int>",
            "std::vector<in t>",
            "std::vector<>",
            "std::vector<Other::int>",
            "QMap<int,>",
            "std::QMap<int, int>",
            "foo::std::vector<int>",
        ] {
            assert!(find(name, "arm64").is_empty(), "{name}");
        }
        for name in [
            "Swift::Array<Int>",
            "Foundation.Array<Int>",
            "Swift.Array<UInt>",
            "Swift.Array",
        ] {
            assert!(find(name, "x86_64").is_empty(), "{name}");
        }
        for arch in ["arm64e", "x86_64", "unknown", ""] {
            assert!(find("std::vector<int>", arch).is_empty(), "{arch}");
        }
    }

    #[test]
    fn mismatched_or_incomplete_layout_provenance_is_discarded() {
        let mut rows = vec![];
        for (field, value) in [
            ("declaration", json!("std::vector<bool>")),
            ("declaration", json!("vector<int>")),
            ("language", json!("Swift")),
            ("arch", Value::Null),
            ("pack_id", json!(QT)),
            ("origin", json!(format!("{SDK} · swiftc MemoryLayout"))),
            (
                "origin",
                json!("SDKs/Apple/MacOSX14.sdk/usr/include/c++/v1 · clang++ sizeof / alignof"),
            ),
            ("size", json!(-1)),
            ("alignment", json!(3)),
            ("alignment", Value::Null),
        ] {
            let mut row = vector();
            row[field] = value;
            rows.push(row);
        }
        let dir = index(manifest(), rows);
        assert!(lookup_in(Some(dir.path()), "std::vector<int>", "arm64").is_empty());
        let dir = index(json!({"packs": {(SDK): ["Swift"]}}), vec![vector()]);
        assert!(lookup_in(Some(dir.path()), "std::vector<int>", "arm64").is_empty());
    }

    #[test]
    fn legacy_shards_never_lend_a_layout_to_the_base_or_another_instance() {
        let mut old = vector();
        old["name"] = json!("vector");
        old.as_object_mut().unwrap().remove("pack_id");
        let declaration = json!({"name":"vector", "language":"C++", "module":"libc++",
            "declaration":"class vector {", "origin":format!("{SDK}/usr/include/c++/v1/vector:1")});
        let dir = index(
            json!({"modules":["libc++"]}),
            vec![old, declaration.clone()],
        );
        let find = |name| lookup_in(Some(dir.path()), name, "arm64");
        assert_eq!(find("std::vector"), vec![declaration]);
        assert_eq!(find("std::vector<int>")[0]["name"], "vector<int>");
        assert!(find("std::vector<bool>").is_empty());
    }

    #[test]
    fn local_fallback_is_independent_of_the_sdk() {
        assert!(lookup("../String", "arm64").is_empty());
        assert_eq!(lookup_in(None, "guard", "arm64"), fallback("guard"));
        assert_eq!(lookup_in(None, "uint64_t", "arm64"), fallback("uint64_t"));
        assert!(lookup_in(None, "Other.uint64_t", "arm64").is_empty());
        assert!(lookup_in(None, "std::vector<int>", "arm64").is_empty());
        assert_eq!(fallback("guard")[0]["language"], "Swift");
        assert!(
            fallback("uint64_t")[0]["origin"]
                .as_str()
                .unwrap()
                .contains("minimal.h")
        );
        assert!(fallback("NSString").is_empty());
    }
    #[test]
    #[ignore = "requires a local --measure index with Apple SDK and QtCore"]
    fn imported_layouts_match_exact_instances() {
        for arch in ["arm64", "x86_64"] {
            for name in [
                "std::vector<int>",
                "std::vector<bool>",
                "std::map<int,int>",
                "Swift.Array<Int>",
                "Swift.Dictionary<Int, String>",
                "QList<int>",
                "QMap<int,int>",
            ] {
                let rows = lookup(name, arch);
                assert!(
                    rows.iter().any(|v| v["arch"] == arch
                        && v["size"].is_u64()
                        && v["alignment"].is_u64()),
                    "{name} {arch}"
                );
            }
            for name in [
                "std::vector",
                "Other::vector<int>",
                "__C.Array<Int>",
                "Swift.Array",
            ] {
                assert!(
                    lookup(name, arch).iter().all(|v| v.get("size").is_none()),
                    "{name} {arch}"
                );
            }
        }
    }

    #[test]
    fn imported_declarations_have_real_origins() {
        if std::env::var_os("ZWORD_TEST_ASSETS").is_none() {
            return;
        }
        for (name, arch, needle) in [
            ("Swift.String", "x86_64", ".swiftinterface:"),
            ("NSString", "arm64", "NSString.h:"),
            ("std::vector", "arm64", "/c++/v1/"),
            ("QString", "x86_64", "qstring.h:"),
        ] {
            let rows = lookup(name, arch);
            assert!(
                rows.iter()
                    .any(|v| v["origin"].as_str().unwrap().contains(needle)),
                "{name} {rows:?}"
            );
        }
    }
}
