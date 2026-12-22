//! Qt moc records in 64-bit Mach-O images. The QMetaObject points at both
//! the string table and the word table. A method's index is local to the
//! class and names a case in the shared dispatcher, never an IMP pointer.
use crate::macho_fixups::{FixupStatus, FixupTable};
use crate::macho_meta::{MachoMeta, PointerSource, PtrRead, pointer_source};
use serde::Serialize;
use std::collections::BTreeMap;

#[path = "qt_project.rs"]
mod project;
pub use project::export;

#[derive(Debug, Serialize)]
pub struct Argument {
    pub name: String,
    pub ty: String,
}

#[derive(Debug, Serialize, Clone)]
pub struct InvokeEvidence {
    /// The first machine-code block selected by this local InvokeMetaMethod ID.
    /// This is an address inside the shared dispatcher, not an independent IMP.
    pub case_pc: String,
    /// A direct call or tail jump observed on the selected path, when its
    /// destination is an indexed function entry.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub call_pc: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub call_target: Option<String>,
    /// `branch_only` keeps the dispatcher association without inventing an
    /// implementation target. `direct_call` and `tail_jump` identify a
    /// validated local function edge.
    pub relation: &'static str,
    /// Independent observations supporting the association.
    pub evidence: Vec<&'static str>,
}

#[derive(Debug, Serialize)]
pub struct Method {
    pub local_index: u32,
    pub name: String,
    pub kind: &'static str,
    pub access: &'static str,
    pub result: String,
    pub arguments: Vec<Argument>,
    pub flags: u32,
    /// Static evidence for this method's local branch in the shared Qt
    /// dispatcher. A missing value means the instruction shape was not
    /// sufficiently identifiable for this architecture or binary.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub invoke: Option<InvokeEvidence>,
}

impl Method {
    pub fn signature(&self) -> String {
        let types: Vec<_> = self.arguments.iter().map(|a| a.ty.as_str()).collect();
        format!("{}({})", self.name, types.join(", "))
    }

    fn qualifier(&self) -> &'static str {
        if self.flags & 0x100 != 0 {
            " const"
        } else {
            ""
        }
    }

    fn cpp_name(&self, owner: &str) -> String {
        format!("{owner}::{}{}", self.signature(), self.qualifier())
    }
}

#[derive(Debug, Serialize)]
pub struct Property {
    pub name: String,
    pub ty: String,
    pub flags: u32,
    pub notify_index: Option<u32>,
}

#[derive(Debug, Serialize)]
pub struct Enumeration {
    pub name: String,
    /// Raw 32-bit values, in declaration order. The original signedness
    /// of a C++ enum is not encoded in these moc revisions.
    pub keys: Vec<(String, u32)>,
    pub flags: u32,
}

#[derive(Debug, Serialize)]
pub struct MetaObject {
    pub address: u64,
    pub revision: u32,
    pub name: String,
    pub superclass: Option<String>,
    pub dispatcher: Option<u64>,
    pub class_info: Vec<(String, String)>,
    pub methods: Vec<Method>,
    pub properties: Vec<Property>,
    pub enums: Vec<Enumeration>,
}

#[derive(Debug, Serialize)]
pub struct Report {
    pub classes: Vec<MetaObject>,
    pub warnings: Vec<String>,
}

// Numbers common to the Qt 5 and 6 QMetaType::Type tables. User types
// normally use the high bit and a string index. A numeric code outside this
// common subset remains explicit instead of taking a guessed platform type.
fn builtin(id: u32, qt6: bool) -> String {
    const NAMES: &[&str] = &[
        "",
        "bool",
        "int",
        "uint",
        "qlonglong",
        "qulonglong",
        "double",
        "QChar",
        "QVariantMap",
        "QVariantList",
        "QString",
        "QStringList",
        "QByteArray",
        "QBitArray",
        "QDate",
        "QTime",
        "QDateTime",
        "QUrl",
        "QLocale",
        "QRect",
        "QRectF",
        "QSize",
        "QSizeF",
        "QLine",
        "QLineF",
        "QPoint",
        "QPointF",
        "QRegExp",
        "QVariantHash",
        "QEasingCurve",
        "QUuid",
        "void*",
        "long",
        "short",
        "char",
        "ulong",
        "ushort",
        "uchar",
        "float",
        "QObject*",
        "signed char",
        "QVariant",
        "QModelIndex",
        "void",
        "QRegularExpression",
        "QJsonValue",
        "QJsonObject",
        "QJsonArray",
        "QJsonDocument",
        "QByteArrayList",
        "QPersistentModelIndex",
        "std::nullptr_t",
    ];
    #[rustfmt::skip]
    const GUI: &[&str] = &[
        "QFont", "QPixmap", "QBrush", "QColor", "QPalette", "QIcon", "QImage", "QPolygon",
        "QRegion", "QBitmap", "QCursor", "QKeySequence", "QPen", "QTextLength", "QTextFormat",
        "QMatrix", "QTransform", "QMatrix4x4", "QVector2D", "QVector3D", "QVector4D",
        "QQuaternion", "QPolygonF", "QColorSpace",
    ];
    let gui_start = if qt6 { 0x1000 } else { 64 };
    let widget = if qt6 { 0x2000 } else { 121 };
    match id {
        27 | 0x100f if qt6 => format!("QMetaType#{id}"),
        n if n == widget => "QSizePolicy".into(),
        n if n >= gui_start && n - gui_start < GUI.len() as u32 => {
            GUI[(n - gui_start) as usize].into()
        }
        n if n > 0 && n < NAMES.len() as u32 => NAMES[n as usize].into(),
        _ => format!("QMetaType#{id}"),
    }
}

fn word(data: &[u8], index: usize) -> Option<u32> {
    let start = index.checked_mul(4)?;
    Some(u32::from_le_bytes(
        data.get(start..)?.get(..4)?.try_into().ok()?,
    ))
}

fn tail(meta: &MachoMeta, address: u64) -> Option<&[u8]> {
    let section = meta.section_at(address)?;
    if section.name != "__const" && section.name != "__data" {
        return None;
    }
    section
        .data
        .as_deref()?
        .get((address - section.address) as usize..)
}

fn identifier(s: &str) -> bool {
    s.as_bytes().first().is_some_and(|c| !c.is_ascii_digit())
        && s.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')
}

// Shared work limits also charge failed candidates and repeated strings.
struct Budget {
    entries: usize,
    bytes: usize,
    exhausted: bool,
}

impl Budget {
    fn charge(&mut self, entries: usize, bytes: usize) -> Option<()> {
        if entries > self.entries || bytes > self.bytes {
            self.exhausted = true;
            return None;
        }
        self.entries -= entries;
        self.bytes -= bytes;
        Some(())
    }
}

struct Tables<'a> {
    data: &'a [u8],
    strings: &'a [u8],
    revision: u32,
    budget: &'a mut Budget,
}

impl Tables<'_> {
    fn at(&self, i: usize) -> Option<u32> {
        word(self.data, i)
    }

    fn string(&mut self, id: u32) -> Option<String> {
        let i = id as usize;
        if i > 65_535 {
            return None;
        }
        let (offset, len) = if self.revision >= 9 {
            // Qt 6 stores pairs of offset and length before the strings.
            let first = word(self.strings, 0)? as usize;
            let off = word(self.strings, 2 * i)? as usize;
            if first % 8 != 0 || (i + 1) * 8 > first || off < first {
                return None;
            }
            (off, word(self.strings, 2 * i + 1)? as usize)
        } else {
            // Qt 5 uses 24-byte QByteArrayData records. The signed offset
            // is relative to the record, not relative to the table.
            let start = i * 24;
            let row = self.strings.get(start..start + 24)?;
            let delta = i64::from_le_bytes(row[16..24].try_into().ok()?);
            let first = i64::from_le_bytes(self.strings.get(16..24)?.try_into().ok()?);
            let off = (start as i64).checked_add(delta)?;
            if first < (start + 24) as i64
                || first % 24 != 0
                || off < first
                || word(row, 0)? != u32::MAX
            {
                return None;
            }
            (usize::try_from(off).ok()?, word(row, 1)? as usize)
        };
        if len > 4096 {
            return None;
        }
        self.budget.charge(1, len)?;
        let bytes = self.strings.get(offset..)?;
        if *bytes.get(len)? != 0 {
            return None;
        }
        let s = std::str::from_utf8(&bytes[..len]).ok()?;
        if s.chars().any(char::is_control) {
            return None;
        }
        Some(s.to_owned())
    }

    fn name(&mut self, index: usize) -> Option<String> {
        let s = self.string(self.at(index)?)?;
        identifier(&s).then_some(s)
    }

    fn ty(&mut self, index: usize) -> Option<String> {
        let id = self.at(index)?;
        if id & 0x8000_0000 == 0 {
            return Some(builtin(id, self.revision >= 9));
        }
        let s = self.string(id & 0x7fff_ffff)?;
        (!s.is_empty() && !s.contains(['{', '}', ';', '#', '/', '\\'])).then_some(s)
    }

    fn read(&mut self, address: u64, dispatcher: Option<u64>) -> Option<MetaObject> {
        if self.at(1)? != 0 {
            return None;
        }
        let name = self.string(0)?;
        if !name.split("::").all(identifier) {
            return None;
        }
        let qt6 = self.revision >= 9;
        let mut end = 14usize;
        let mut tables = [(0, 0); 5];
        let widths = [
            2,
            if qt6 { 6 } else { 5 },
            if qt6 { 5 } else { 3 },
            if self.revision >= 8 { 5 } else { 4 },
            if qt6 { 6 } else { 5 },
        ];
        for (i, width) in widths.into_iter().enumerate() {
            let n = self.at(2 + 2 * i)? as usize;
            let start = self.at(3 + 2 * i)? as usize;
            if n > 4096 || (n == 0 && start != 0) || (n > 0 && start < end) {
                return None;
            }
            if n != 0 {
                end = start + n * width;
                self.at(end - 1)?;
            }
            tables[i] = (n, start);
        }
        let (count, start) = tables[0];
        let mut class_info = Vec::new();
        for i in 0..count {
            let row = start + i * 2;
            class_info.push((self.string(self.at(row)?)?, self.string(self.at(row + 1)?)?));
        }
        let (count, start) = tables[1];
        let signals = self.at(13)? as usize;
        if signals > count || (count > 0 && dispatcher.is_none()) {
            return None;
        }
        let mut methods = Vec::new();
        for i in 0..count {
            let row = start + i * widths[1];
            let flags = self.at(row + 4)?;
            let kind = match flags & 12 {
                4 => "signal",
                8 => "slot",
                0 => "invokable",
                _ => return None,
            };
            if (kind == "signal") != (i < signals) {
                return None;
            }
            let access = match flags & 3 {
                0 => "private",
                1 => "protected",
                2 => "public",
                _ => return None,
            };
            let params = self.at(row + 2)? as usize;
            let argc = self.at(row + 1)? as usize;
            if argc > 256 || params < start + count * widths[1] {
                return None;
            }
            let result = self.ty(params)?;
            let mut arguments = Vec::new();
            for j in 0..argc {
                let ty = self.ty(params + 1 + j)?;
                let name = self.string(self.at(params + 1 + argc + j)?)?;
                if !name.is_empty() && !identifier(&name) {
                    return None;
                }
                arguments.push(Argument { name, ty });
            }
            methods.push(Method {
                local_index: i as u32,
                name: self.name(row)?,
                kind,
                access,
                result,
                arguments,
                flags,
                invoke: None,
            });
        }
        let (count, start) = tables[2];
        let mut properties = Vec::new();
        for i in 0..count {
            let row = start + i * widths[2];
            let flags = self.at(row + 2)?;
            // Qt 6 dedicates a word to the notify ID even when the Qt 5
            // Notify bit is clear. An inherited signal is not a local index.
            let notify_index = if !qt6 && flags & 0x0040_0000 == 0 {
                None
            } else {
                let slot = if qt6 { row + 3 } else { start + count * 3 + i };
                let id = self.at(slot)?;
                (id < signals as u32).then_some(id)
            };
            properties.push(Property {
                name: self.name(row)?,
                ty: self.ty(row + 1)?,
                flags,
                notify_index,
            });
        }
        let (count, start) = tables[3];
        let mut enums = Vec::new();
        for i in 0..count {
            let row = start + i * widths[3];
            let at = row + widths[3] - 3;
            let flags = self.at(at)?;
            let n = self.at(at + 1)? as usize;
            let keys_at = self.at(at + 2)? as usize;
            if n > 4096 || (n > 0 && keys_at < start + count * widths[3]) {
                return None;
            }
            let mut keys = Vec::new();
            for j in 0..n {
                keys.push((self.name(keys_at + 2 * j)?, self.at(keys_at + 2 * j + 1)?));
            }
            enums.push(Enumeration {
                name: self.name(row)?,
                keys,
                flags,
            });
        }
        Some(MetaObject {
            address,
            revision: self.revision,
            name,
            superclass: None,
            dispatcher,
            class_info,
            methods,
            properties,
            enums,
        })
    }
}

fn candidate(
    meta: &MachoMeta,
    pointers: &dyn PointerSource,
    address: u64,
    budget: &mut Budget,
) -> Option<MetaObject> {
    if address % 8 != 0 || address.checked_add(56).is_none() {
        return None;
    }
    // QMetaObject { super, stringdata, data, static_metacall, ... }.
    let strings = pointers.read_ptr(address + 8).target()?;
    let data_address = pointers.read_ptr(address + 16).target()?;
    let data = tail(meta, data_address)?;
    let revision = word(data, 0)?;
    if !(7..=12).contains(&revision) {
        return None;
    }
    meta.bytes(address, if revision >= 9 { 56 } else { 48 })?;
    let strings = tail(meta, strings)?;
    let dispatcher = match pointers.read_ptr(address + 24) {
        PtrRead::Target { address: pc, .. }
            if meta.sections.iter().any(|s| {
                s.flags & 0x8000_0400 != 0 && pc >= s.address && pc - s.address < s.size
            }) =>
        {
            Some(pc)
        }
        PtrRead::Null => None,
        _ => return None,
    };
    Tables {
        data,
        strings,
        revision,
        budget,
    }
    .read(address, dispatcher)
}

/// Inspect moc tables in copied data sections. Any missing fixup or string
/// table makes the affected candidate ineligible. No input code is invoked.
pub fn recover(meta: &MachoMeta, fixups: Option<&FixupTable>) -> Report {
    let mut report = Report {
        classes: Vec::new(),
        warnings: meta.warnings.clone(),
    };
    let pointers = pointer_source(meta, fixups);
    let mut budget = Budget {
        entries: 131_072,
        bytes: 8 * 1024 * 1024,
        exhausted: false,
    };
    let mut tables = BTreeMap::new();
    for section in &meta.sections {
        if matches!(section.name.as_str(), "__const" | "__data")
            && let Some(data) = &section.data
        {
            tables.insert(section.address, data.as_slice());
        }
    }
    let mut inspect = |slot: u64, target: u64| {
        let Some((&start, &data)) = tables.range(..=target).next_back() else {
            return true;
        };
        let Some(data) = data.get((target - start) as usize..) else {
            return true;
        };
        // Filter on the data pointer (QMetaObject + 16). A test of the
        // revision and the class-name index is cheaper than looking up
        // every non-Qt pair of adjacent pointers in the fixup table.
        if slot < 16 || !matches!(word(data, 0), Some(7..=12)) || word(data, 1) != Some(0) {
            return true;
        }
        if budget.charge(1, 0).is_some()
            && let Some(class) = candidate(meta, pointers.as_ref(), slot - 16, &mut budget)
        {
            report.classes.push(class);
        }
        !budget.exhausted && report.classes.len() < 4096
    };
    if let Some(table) = fixups.filter(|t| t.status != FixupStatus::Absent) {
        if !table.is_exhaustive() {
            report.warnings.push("Incomplete loader fixups".into());
        }
        for fix in &table.fixups {
            if fix.width == 8
                && let Some(target) = fix.static_value()
                && !inspect(fix.location, target)
            {
                break;
            }
        }
    } else if meta.chained_fixups.is_some() || meta.chained_fixups_unreadable {
        report.warnings.push("Unavailable loader fixups".into());
    } else {
        'sections: for section in &meta.sections {
            if !section.segment.starts_with("__DATA")
                || !matches!(section.name.as_str(), "__const" | "__data")
            {
                continue;
            }
            let Some(data) = section.data.as_deref() else {
                continue;
            };
            for (i, raw) in data.chunks_exact(8).enumerate() {
                let target = u64::from_le_bytes(raw.try_into().unwrap());
                if target != 0 && !inspect(section.address + (8 * i) as u64, target) {
                    break 'sections;
                }
            }
        }
    }
    if budget.exhausted || report.classes.len() >= 4096 {
        report
            .warnings
            .push("Qt metadata scan limit reached".into());
    }
    let parents: BTreeMap<_, _> = report
        .classes
        .iter()
        .map(|c| (c.address, c.name.clone()))
        .collect();
    for class in &mut report.classes {
        class.superclass = match pointers.read_ptr(class.address) {
            PtrRead::Target { address, .. } => parents.get(&address).cloned(),
            PtrRead::Bind {
                symbol: Some(symbol),
                addend: 0,
                ..
            } => {
                let mangled = if symbol.starts_with("__Z") {
                    &symbol[1..]
                } else {
                    &symbol
                };
                crate::symbols::demangle(mangled).and_then(|(s, _)| {
                    s.strip_suffix("::staticMetaObject")
                        .filter(|base| base.split("::").all(identifier))
                        .map(str::to_owned)
                })
            }
            _ => None,
        };
    }
    report
        .classes
        .sort_by(|a, b| a.name.cmp(&b.name).then(a.address.cmp(&b.address)));
    report
}
