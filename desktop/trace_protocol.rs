//! Local, versioned, newline-delimited JSON. No paths or host handles cross this boundary.
use serde::{Deserialize, Deserializer, Serialize};
use std::collections::BTreeMap;

/// A 64-bit address or count written either as a JSON number or as a
/// "0x..." hex string (the recorder and the host's saved values use hex).
fn number_or_hex<'de, D: Deserializer<'de>>(d: D) -> Result<u64, D::Error> {
    struct NumberOrHex;
    impl serde::de::Visitor<'_> for NumberOrHex {
        type Value = u64;
        fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
            f.write_str("a 64-bit integer or a 0x-prefixed hex string")
        }
        fn visit_u64<E>(self, v: u64) -> Result<u64, E> {
            Ok(v)
        }
        fn visit_str<E: serde::de::Error>(self, s: &str) -> Result<u64, E> {
            let t = s.trim();
            let digits = t
                .strip_prefix("0x")
                .or_else(|| t.strip_prefix("0X"))
                .ok_or_else(|| E::custom("expected a 0x-prefixed hex string"))?;
            if digits.is_empty() || digits.len() > 16 || !digits.bytes().all(|b| b.is_ascii_hexdigit())
            {
                return Err(E::custom("invalid hex value"));
            }
            u64::from_str_radix(digits, 16).map_err(E::custom)
        }
    }
    d.deserialize_any(NumberOrHex)
}

/// Version of this protocol file. Manual requests are accepted at v1 and v2;
/// snapshot replay requires v2.
pub const VERSION: u8 = 2;
pub const MANUAL_VERSION: u8 = 1;
/// Largest newline-delimited frame accepted or produced. Snapshot replays
/// carry region bytes as hex, so the bound is generous but fixed.
pub const MAX_REQUEST: u64 = 64 * 1024 * 1024;
pub const MAX_RESPONSE: u64 = 64 * 1024 * 1024;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Run {
    pub version: u8,
    pub binary_id: String,
    #[serde(deserialize_with = "number_or_hex")]
    pub entry: u64,
    /// Only omitted for a repeat of the previous binary and function.
    pub code: Option<Vec<(u64, String)>>,
    pub args: [u64; 6],
    pub buffer: Option<(usize, Vec<u8>)>,
    pub steps: usize,
    /// v1 checkpoint: 32 observed bytes restored through the private buffer
    /// and the arithmetic flags at `pc`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checkpoint: Option<Checkpoint>,
    /// v2 generic replay from a recorded process snapshot.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snapshot: Option<Snapshot>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Checkpoint {
    pub pc: u64,
    pub flags: u64,
    pub data: Vec<u8>,
}

#[derive(Serialize, Deserialize, Debug, Clone)]
#[serde(deny_unknown_fields)]
pub struct Snapshot {
    /// Where execution starts, in the module's file (unslid) address space,
    /// inside the decoded function.
    #[serde(deserialize_with = "number_or_hex")]
    pub pc: u64,
    /// The 16 general registers and rflags as "0x.." strings. All 17 are
    /// required; `rip` may be present and is ignored (execution starts at
    /// `pc`). Unknown names are rejected.
    pub registers: Registers,
    /// Process memory at its runtime addresses.
    pub regions: Vec<Region>,
    /// Address-space slide: a runtime address is a file address plus this
    /// value. Zero when the recording was taken in the module's own space.
    #[serde(default, deserialize_with = "number_or_hex")]
    pub slide: u64,
}

#[derive(Serialize, Deserialize, Debug, Clone)]
#[serde(deny_unknown_fields)]
pub struct Region {
    #[serde(deserialize_with = "number_or_hex")]
    pub start: u64,
    #[serde(deserialize_with = "number_or_hex")]
    pub size: u64,
    /// Permissions from the recorder: 'r', 'w' and 'x' in that order.
    pub perm: String,
    #[serde(default)]
    pub name: String,
    /// Hex bytes readable from `start`; fewer than `size` when truncated.
    #[serde(default)]
    pub data: String,
    /// True when the recorder could not capture the whole region.
    #[serde(default)]
    pub truncated: bool,
    /// The recorder expects this region to hold code. Its recorded bytes are
    /// checked against the function's file bytes where they overlap.
    #[serde(default)]
    pub code: bool,
}

#[derive(Serialize, Deserialize, Debug)]
pub struct Reply {
    pub version: u8,
    pub binary_id: String,
    pub entry: u64,
    pub result: Result<Trace, String>,
}

pub type Registers = BTreeMap<String, String>;
#[derive(Serialize, Deserialize, Debug)]
pub struct Trace {
    pub backend: String,
    pub entry: String,
    pub stop: String,
    pub detail: String,
    pub initial: Registers,
    #[serde(rename = "final")]
    pub last: Registers,
    pub steps: Vec<Step>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub buffer: Option<(usize, Vec<u8>)>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<PathView>,
    /// Only for snapshot replay: how the recorded regions were mapped and
    /// what the emulator's memory differs from the snapshot in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snapshot: Option<SnapshotOutcome>,
}

/// A bounded interpretation of one trace. `step` is always zero-based.
#[derive(Serialize, Deserialize, Debug, Default)]
pub struct PathView {
    pub visited: usize,
    pub available: usize,
    pub branches: usize,
    pub stack_writes: usize,
    pub unknown: usize,
    pub truncated: bool,
    pub statements: Vec<Statement>,
}

#[derive(Serialize, Deserialize, Debug)]
pub struct Statement {
    pub step: usize,
    pub kind: String,
    pub code: String,
    pub value: String,
    pub derived: bool,
}
#[derive(Serialize, Deserialize, Debug)]
pub struct Step {
    pub pc: String,
    pub instruction: String,
    pub next: String,
    pub changes: Registers,
    pub memory: Vec<Memory>,
}
#[derive(Serialize, Deserialize, Debug)]
pub struct Memory {
    pub op: String,
    pub address: String,
    pub size: usize,
    pub value: String,
}

#[derive(Serialize, Deserialize, Debug, Default)]
pub struct SnapshotOutcome {
    /// Regions as requested, with what the emulator actually mapped.
    pub regions: Vec<MappedRegion>,
    /// Recorded bytes that are not mapped, and accesses the emulator had to
    /// answer without a recorded snapshot.
    pub gaps: Vec<Gap>,
    /// Recorded code bytes that differ from the decoded file bytes.
    pub code_mismatch: Vec<Changed>,
    /// Contiguous recorded memory changed by the replayed instructions.
    pub diffs: Vec<Changed>,
    /// Accesses whose size is outside the recorded event vocabulary.
    pub skipped_events: usize,
}

#[derive(Serialize, Deserialize, Debug)]
pub struct MappedRegion {
    pub start: String,
    pub size: u64,
    pub name: String,
    /// "mapped" (all recorded bytes restored), "partial" (a prefix of the
    /// recorded data was restored; the rest is in `gaps`), "conflict"
    /// (overlaps a private trampoline page or an earlier region; not
    /// mapped), or "unreadable" (not readable; registered as a gap).
    pub status: String,
    /// Bytes of the snapshot's recorded data that are present in the emulator.
    pub restored: u64,
}

#[derive(Serialize, Deserialize, Debug)]
pub struct Gap {
    pub start: String,
    pub end: String,
    /// Why the bytes are not present in the emulator.
    pub reason: String,
}

#[derive(Serialize, Deserialize, Debug, PartialEq)]
pub struct Changed {
    pub address: String,
    pub size: usize,
    /// Snapshot bytes; an empty string when the snapshot has none.
    pub before: String,
    pub after: String,
}

#[allow(dead_code)]
fn value_u64(v: &serde_json::Value) -> Option<u64> {
    if let Some(n) = v.as_u64() {
        return Some(n);
    }
    let s = v.as_str()?.trim();
    let digits = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X"))?;
    if digits.is_empty() || digits.len() > 16 || !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    u64::from_str_radix(digits, 16).ok()
}

impl Snapshot {
    /// Convert a saved recording value (the observer's `record` reply: `pc`,
    /// `registers`, `regions`, `steps`, `stopReason`) into a replay snapshot.
    ///
    /// The recorder reports its stop position and step PCs as module file
    /// addresses while registers and regions are live (slid) process
    /// addresses. The slide is derived from the live `rip` register against
    /// `pc` when it is page aligned; otherwise the recording is taken to be
    /// in the module's own address space (slide 0). Region fields other than
    /// the ones below (e.g. the recorder's byte count `read`) are ignored.
    #[allow(dead_code)]
    pub fn from_record(record: &serde_json::Value) -> Result<Self, String> {
        let pc = value_u64(&record["pc"]).ok_or("录制缺少断点位置")?;
        let registers_value = record["registers"]
            .as_object()
            .ok_or("录制寄存器无效")?;
        let mut registers = Registers::new();
        for (name, value) in registers_value {
            let text = match value.as_str() {
                Some(s) => s.to_owned(),
                None => match value.as_u64() {
                    Some(n) => format!("{n:#x}"),
                    None => return Err("录制寄存器无效".into()),
                },
            };
            registers.insert(name.clone(), text);
        }
        let slide = registers
            .get("rip")
            .and_then(|s| value_u64(&serde_json::Value::String(s.clone())))
            .filter(|rip| *rip >= pc && (*rip - pc) % 4096 == 0 && *rip > pc)
            .map_or(0, |rip| rip - pc);
        let list = record["regions"].as_array().ok_or("录制缺少内存区域")?;
        let mut regions = Vec::with_capacity(list.len());
        for item in list {
            let start = value_u64(&item["start"]).ok_or("录制内存区域无效")?;
            let size = value_u64(&item["size"]).ok_or("录制内存区域无效")?;
            let perm = item["perm"].as_str().unwrap_or("---").to_owned();
            let name = item["name"].as_str().unwrap_or_default().to_owned();
            let data = item["data"].as_str().unwrap_or_default().to_owned();
            let truncated = item["truncated"].as_bool().unwrap_or(false);
            let code = item["code"].as_bool().unwrap_or(false);
            regions.push(Region {
                start,
                size,
                perm,
                name,
                data,
                truncated,
                code,
            });
        }
        Ok(Self {
            pc,
            registers,
            regions,
            slide,
        })
    }
}
