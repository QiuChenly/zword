//! One atomic file per recording. Names are display data, never storage keys.
//! Records live under the project that opened the binary; compatibility is
//! decided by the binary identity, never by the file or app name.
use crate::engine::{Result, io};
use serde_json::{Value, json};
use std::{
    fs,
    io::Read,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

/// A recording carries a process snapshot (registers + region bytes as hex)
/// and up to 2048 steps, so the bound is generous but fixed.
pub const MAX_RECORD: u64 = 128 * 1024 * 1024;

pub fn valid_key(s: &str, n: usize) -> bool {
    s.len() == n
        && s.bytes()
            .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
}

/// Stable project identity derived from the opened file's resolved path.
/// Renaming the outer app bundle does not change it; two separately built
/// programs get separate stores.
pub fn project_key(path: &Path) -> String {
    let mut input = b"zword-project:".to_vec();
    input.extend_from_slice(path.to_string_lossy().as_bytes());
    sha256_hex(&input)
}

fn sha256_hex(data: &[u8]) -> String {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];
    let mut msg = data.to_vec();
    let bit_len = (data.len() as u64).wrapping_mul(8);
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());
    for chunk in msg.chunks_exact(64) {
        let mut w = [0u32; 64];
        for (i, word) in w[..16].iter_mut().enumerate() {
            *word = u32::from_be_bytes(chunk[i * 4..i * 4 + 4].try_into().unwrap());
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ (!e & g);
            let t1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        for (slot, v) in h.iter_mut().zip([a, b, c, d, e, f, g, hh]) {
            *slot = slot.wrapping_add(v);
        }
    }
    h.iter().map(|v| format!("{v:08x}")).collect()
}

pub struct Records<'a> {
    path: PathBuf,
    binary: &'a str,
}
impl<'a> Records<'a> {
    pub fn new(work: &Path, project: &str, binary: &'a str) -> Result<Self> {
        if !valid_key(project, 64) {
            return Err("项目标识无效".into());
        }
        let root = work.join("recordings");
        let path = root.join(project);
        if root.is_symlink() || path.is_symlink() {
            return Err("录制目录无效".into());
        }
        Ok(Self { path, binary })
    }
    fn file(&self, id: &str) -> Result<PathBuf> {
        if !valid_key(id, 32) {
            return Err("录制编号无效".into());
        }
        Ok(self.path.join(format!("{id}.json")))
    }
    fn read(&self, id: &str) -> Result<Value> {
        let p = self.file(id)?;
        if p.is_symlink() || !p.is_file() || fs::metadata(&p).map_err(io)?.len() > MAX_RECORD {
            return Err("找不到这条录制或数据无效".into());
        }
        let v: Value = serde_json::from_slice(&fs::read(p).map_err(io)?).map_err(io)?;
        if v["recording"] != id || v["state"] != "recorded" {
            return Err("录制身份不一致".into());
        }
        Ok(v)
    }
    /// Compatible means the same binary identity: the recording was taken
    /// from this exact build, so its PCs and bytes still describe it.
    fn matches(&self, v: &Value) -> bool {
        v["binaryId"] == self.binary
    }
    pub fn list(&self) -> Result<Vec<Value>> {
        let mut out = Vec::new();
        if !self.path.exists() {
            return Ok(out);
        }
        for item in fs::read_dir(&self.path).map_err(io)? {
            let p = item.map_err(io)?.path();
            let Some(id) = p
                .file_name()
                .and_then(|s| s.to_str())
                .and_then(|s| s.strip_suffix(".json"))
            else {
                continue;
            };
            let Ok(v) = self.read(id) else { continue };
            out.push(json!({"id":id,"label":v["label"],"pc":v["pc"],"entry":v["entry"],
                "steps":crate::state::rows(&v["steps"]).len(),"compatible":self.matches(&v),"saved":v["saved"]}));
        }
        out.sort_by_key(|v| std::cmp::Reverse(v["saved"].as_str().unwrap_or("").to_owned()));
        Ok(out)
    }
    pub fn get(&self, id: Option<&str>) -> Result<Value> {
        let list = self.list()?;
        let selected = id.or_else(|| {
            list.iter()
                .find(|v| v["compatible"] == true)?
                .get("id")?
                .as_str()
        });
        let mut record = json!({"state":"exited"});
        if let Some(id) = selected {
            let v = self.read(id)?;
            if self.matches(&v) {
                record = v;
            }
        }
        record["recordings"] = Value::Array(list);
        Ok(record)
    }
    pub fn save(&self, record: &mut Value, id: Option<&str>, label: &str) -> Result<()> {
        if !self.matches(record) || record["state"] != "recorded" {
            return Err("录制没有完成".into());
        }
        let old = id.map(|name| self.read(name)).transpose()?;
        let mut random = [0u8; 16];
        fs::File::open("/dev/urandom")
            .and_then(|mut f| f.read_exact(&mut random))
            .map_err(io)?;
        let new_id: String = random.iter().map(|b| format!("{b:02x}")).collect();
        let key = id.unwrap_or(&new_id);
        let name = label.trim();
        if name.chars().count() > 80 || name.chars().any(char::is_control) {
            return Err("录制名称无效".into());
        }
        record["recording"] = json!(key);
        record["label"] = if !name.is_empty() {
            json!(name)
        } else if let Some(prior) = old {
            prior["label"].clone()
        } else {
            json!(format!("录制 · {}", &key[..8]))
        };
        record["saved"] = json!(format!(
            "{:020}",
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_err(io)?
                .as_nanos()
        ));
        let path = self.file(key)?;
        fs::create_dir_all(&self.path).map_err(io)?;
        let mut file = tempfile::NamedTempFile::new_in(&self.path).map_err(io)?;
        serde_json::to_writer(&mut file, record).map_err(io)?;
        if file.as_file().metadata().map_err(io)?.len() > MAX_RECORD {
            return Err("录制超出保存上限".into());
        }
        file.as_file().sync_all().map_err(io)?;
        if id.is_some() {
            file.persist(path).map_err(io)?;
        } else {
            file.persist_noclobber(path).map_err(io)?;
        }
        record["recordings"] = Value::Array(self.list()?);
        Ok(())
    }
}

#[test]
fn same_labels_are_distinct_and_a_new_build_only_replaces_the_selected_record() {
    let work = tempfile::tempdir().unwrap();
    let a = Records::new(work.path(), &"a".repeat(64), "v1").unwrap();
    let b = Records::new(work.path(), &"b".repeat(64), "v1").unwrap();
    let make = |bin: &str, pc: &str| {
        json!({"binaryId":bin,"entry":"0x100","pc":pc,"state":"recorded",
            "registers":{"rax":"0x0"},"regions":[],"steps":[{"pc":pc,"registers":{}}]})
    };
    let mut one = make("v1", "0x101");
    a.save(&mut one, None, "离线").unwrap();
    let mut two = make("v1", "0x105");
    a.save(&mut two, None, "离线").unwrap();
    b.save(&mut make("v1", "0x101"), None, "离线").unwrap();
    let id = one["recording"].as_str();
    assert_ne!(one["recording"], two["recording"], "same label is still two records");
    assert_eq!(a.list().unwrap().len(), 2);
    assert_eq!(b.list().unwrap().len(), 1);
    assert!(b.get(id).is_err(), "another project cannot read this record");
    assert!(a.save(&mut json!({"state":"cancelled"}), id, "bad").is_err());
    assert_eq!(a.get(id).unwrap()["label"], "离线");
    let list = a.list().unwrap();
    assert_eq!(list[0]["entry"], "0x100");
    assert_eq!(list[0]["compatible"], true);
    // Same project directory, different binary identity: the old record stays
    // visible but is no longer compatible, and only an explicit id replaces it.
    let new = Records::new(work.path(), &"a".repeat(64), "v2").unwrap();
    assert_eq!(new.get(id).unwrap()["state"], "exited");
    new.save(&mut make("v2", "0x101"), id, "新版").unwrap();
    assert_eq!(new.get(id).unwrap()["label"], "新版");
    assert_eq!(new.get(id).unwrap()["binaryId"], "v2");
    assert_eq!(a.get(id).unwrap()["state"], "exited");
    assert_eq!(new.list().unwrap().len(), 2);
    assert_eq!(
        new.list()
            .unwrap()
            .iter()
            .filter(|v| v["compatible"] == true)
            .count(),
        1
    );
    assert_eq!(b.list().unwrap().len(), 1);
    assert!(a.get(Some("../other")).is_err());
}

#[test]
fn project_key_is_stable_and_distinct() {
    let a = project_key(Path::new("/tmp/one/Demo.app/Contents/MacOS/Demo"));
    let b = project_key(Path::new("/tmp/two/Demo.app/Contents/MacOS/Demo"));
    assert!(valid_key(&a, 64));
    assert_eq!(a, project_key(Path::new("/tmp/one/Demo.app/Contents/MacOS/Demo")));
    assert_ne!(a, b);
    // Known SHA-256 vector for the prefix check.
    assert_eq!(
        sha256_hex(b""),
        "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
    );
}
