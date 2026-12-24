//! The listing and optional trace provider read the same pinned, reachable instructions.
use crate::{
    engine::{Job, Result, io},
    state::{hex, rows},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::fmt::Write;

const PAGE: usize = 256;
const MAX_BLOCKS: usize = 8192;
const MAX_INSTRUCTIONS: usize = 32768;

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Pin {
    pub entry: String,
    artifact: String,
    blocks: usize,
    pub instructions: usize,
    pub status: String,
}

pub struct Instruction {
    pub address: u64,
    pub bytes: String,
    pub flow: String,
    text: String,
}

impl Pin {
    pub fn from_view(id: &str, view: &Value) -> Option<Self> {
        let g = &view["graph"];
        (view["binary_id"] == id).then_some(Self {
            entry: hex(&view["address"])?,
            artifact: g["artifact_id"].as_str()?.to_owned(),
            blocks: g["block_count"].as_u64()?.try_into().ok()?,
            instructions: g["instruction_count"].as_u64()?.try_into().ok()?,
            status: g["status"].as_str()?.to_owned(),
        })
    }

    pub fn read(&self, job: &Job, id: &str) -> Result<Vec<Instruction>> {
        self.collect(id, |offset| {
            job.invoke(
                "read",
                &[
                    id,
                    &self.entry,
                    "--artifact-id",
                    &self.artifact,
                    "--offset",
                    &offset.to_string(),
                    "--limit",
                    &PAGE.to_string(),
                ],
            )
        })
    }

    fn collect(
        &self,
        id: &str,
        mut fetch: impl FnMut(usize) -> Result<Value>,
    ) -> Result<Vec<Instruction>> {
        let entry = u64::from_str_radix(self.entry.strip_prefix("0x").ok_or("缺少函数入口")?, 16)
            .map_err(io)?;
        if self.entry != format!("{entry:#x}")
            || self.artifact.len() != 64
            || !self.artifact.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return Err("无效的函数图标识".into());
        }
        if self.instructions == 0 || self.blocks == 0 {
            return Err("函数图没有可用的指令。可在指令页按地址浏览。".into());
        }
        if self.instructions > MAX_INSTRUCTIONS || self.blocks > MAX_BLOCKS {
            return Err(format!(
                "函数图超过 {MAX_BLOCKS} 个基本块或 {MAX_INSTRUCTIONS} 条指令。请在指令页按地址浏览。"
            ));
        }
        let mut code = Vec::with_capacity(self.instructions);
        let mut offset = 0;
        for _ in 0..64 {
            let page = fetch(offset)?;
            let blocks = rows(&page["blocks"]);
            let end = offset + blocks.len();
            if page["binary_id"] != id
                || page["address"] != entry
                || page["artifact_id"] != self.artifact
                || page["instruction_count"] != self.instructions
                || page["block_count"] != self.blocks
                || page["status"] != self.status
                || page["offset"] != offset
                || blocks.is_empty()
                || blocks.len() > PAGE
                || end > self.blocks
                || page.get("next_offset") != Some(&json!((end < self.blocks).then_some(end)))
            {
                return Err("函数图与当前切片、入口或分页信息不一致。请重新打开函数。".into());
            }
            for block in blocks {
                let mut expected = block["start"].as_u64().ok_or("缺少基本块起点")?;
                let instructions = block["instructions"].as_array().ok_or("缺少指令列表")?;
                for ins in instructions {
                    let bytes = ins["bytes"].as_str().ok_or("缺少指令字节")?;
                    let text = ins["text"].as_str().ok_or("缺少汇编文本")?;
                    if ins["address"] != expected
                        || !(2..=30).contains(&bytes.len())
                        || bytes.len() % 2 != 0
                        || ins["size"] != bytes.len() / 2
                        || !bytes.bytes().all(|b| b.is_ascii_hexdigit())
                        || text.is_empty()
                        || text.len() > 512
                        || text.contains(['\n', '\r'])
                        || code.len() >= self.instructions
                    {
                        return Err("基本块中的指令位置、机器码或文本无效".into());
                    }
                    code.push(Instruction {
                        address: expected,
                        bytes: bytes.into(),
                        flow: ins["flow"].as_str().unwrap_or_default().to_owned(),
                        text: text.into(),
                    });
                    expected = expected
                        .checked_add((bytes.len() / 2) as u64)
                        .ok_or("指令地址溢出")?;
                }
            }
            offset = end;
            if offset == self.blocks {
                break;
            }
        }
        if offset != self.blocks
            || code.len() != self.instructions
            || !code.iter().any(|i| i.address == entry)
        {
            return Err("函数图的基本块、指令数量或入口不完整".into());
        }
        code.sort_unstable_by_key(|i| i.address);
        if code
            .windows(2)
            .any(|w| w[0].address + (w[0].bytes.len() / 2) as u64 > w[1].address)
        {
            return Err("函数图内存在重叠的指令，无法唯一定位。".into());
        }
        Ok(code)
    }

    pub fn listing(&self, job: &Job, id: &str) -> Result<Value> {
        let code = self.read(job, id)?;
        let mut warnings = Vec::new();
        if self.status != "complete" {
            warnings.push("函数图不完整，仅显示已解码的指令。");
        }
        Ok(
            json!({"title":self.entry, "address":self.entry, "text":format_asm(&code),
            "language":"asm", "status":self.status, "warnings":warnings, "related":[], "graph":self,
            "sites":code.iter().map(|i| [format!("{:#x}", i.address)]).collect::<Vec<_>>() }),
        )
    }
}

fn format_asm(code: &[Instruction]) -> String {
    let width = code.iter().map(|i| i.bytes.len() / 2).max().unwrap_or(1) * 3 - 1;
    let pc_width = code.last().map_or(0, |i| format!("{:#x}", i.address).len());
    let mut result = String::new();
    for ins in code {
        let raw = ins.bytes.to_ascii_uppercase();
        let pc = format!("{:#x}", ins.address);
        let _ = write!(result, "{pc:pc_width$}  ");
        for i in (0..raw.len()).step_by(2) {
            if i > 0 {
                result.push(' ');
            }
            result.push_str(&raw[i..i + 2]);
        }
        let padding = width + 1 - raw.len() / 2 * 3;
        let _ = writeln!(result, "{:padding$}  {}", "", ins.text);
    }
    result
}

/// Preserve explicit citations only. The lowest cited instruction is not a
/// range: a folded expression may also cite a separate branch and calls.
pub fn native_lines(data: &Value) -> Result<(String, Vec<Vec<String>>)> {
    let mut text = String::new();
    let mut sites = Vec::new();
    for line in rows(&data["lines"]) {
        let value = line["class_text"]
            .as_str()
            .or_else(|| line["annotated_text"].as_str())
            .or_else(|| line["text"].as_str())
            .ok_or("缺少伪代码行文本")?;
        let mut pcs = Vec::new();
        // Prefer the branch or call over a common earlier value definition when scrolling.
        for address in std::iter::once(&line["control_address"])
            .chain(
                rows(&line["call_sites"])
                    .iter()
                    .map(|site| &site["address"]),
            )
            .chain(std::iter::once(&line["source"]["address"]))
            .filter_map(hex)
        {
            if !pcs.contains(&address) {
                pcs.push(address);
            }
        }
        if value.contains('\n') {
            sites.extend(value.split('\n').map(|_| Vec::new()));
        } else {
            sites.push(pcs);
        }
        text.push_str(value);
        text.push('\n');
    }
    if sites.is_empty() {
        if let Some(plain) = data["pseudocode"].as_str() {
            return Ok((plain.to_owned(), sites));
        }
        return Err(data["message"]
            .as_str()
            .unwrap_or("未恢复出伪代码。请选择函数入口。")
            .to_owned());
    }
    Ok((text, sites))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn controls_and_calls_remain_distinct_from_the_lowest_address() {
        let (text, sites) = native_lines(&json!({"lines":[
            {"text":"signature"},
            {"text":"old", "annotated_text":"name", "class_text":"typed", "source":{"address":"0x010"},
                "control_address":"0x16", "call_sites":[{"address":"0x12"},{"address":"0x16"}]},
            {"text":"native", "annotated_text":"comment\nupdated", "source":{"address":"0xff"}},
            {"text":"return", "source":{"address":"0xf000000000000003"}}
        ]})).unwrap();
        assert_eq!(text, "signature\ntyped\ncomment\nupdated\nreturn\n");
        assert_eq!(
            json!(sites),
            json!([[], ["0x16", "0x12", "0x10"], [], [], ["0xf000000000000003"]])
        );
    }

    #[test]
    fn pinned_pages_check_identity_bytes_progress_and_overlap() {
        let address = 0xf000_0000_0000_0003u64;
        let pin = Pin {
            entry: format!("{address:#x}"),
            artifact: "a".repeat(64),
            instructions: 2,
            blocks: 2,
            status: "partial".into(),
        };
        let page = |offset: usize| {
            let pc = address + (1 - offset) as u64;
            json!({"binary_id":"id", "address":address,"artifact_id":pin.artifact,"offset":offset,"next_offset":(offset==0).then_some(1),
                "instruction_count":2,"block_count":2,"status":"partial","blocks":[{"start":pc,"instructions":[{"address":pc,"bytes":"c3","text":"ret","size":1}]}]})
        };
        let code = pin.collect("id", |i| Ok(page(i))).unwrap();
        assert_eq!(
            format_asm(&code),
            "0xf000000000000003  C3  ret\n0xf000000000000004  C3  ret\n"
        );
        for (key, value) in [
            ("binary_id", json!("other")),
            ("address", json!(2)),
            ("artifact_id", json!("b".repeat(64))),
            ("offset", json!(1)),
            ("next_offset", json!(null)),
            ("next_offset", json!(0)),
            ("block_count", json!(1)),
            ("instruction_count", json!(3)),
            ("status", json!("complete")),
        ] {
            assert!(
                pin.collect("id", |i| {
                    let mut p = page(i);
                    p[key] = value.clone();
                    Ok(p)
                })
                .is_err(),
                "{key}"
            );
        }
        for (bytes, size) in [("c300", 1), ("fg", 1), ("c", 1), ("", 0), ("00c3", 2)] {
            assert!(
                pin.collect("id", |i| {
                    let mut p = page(i);
                    let ins = &mut p["blocks"][0]["instructions"][0];
                    ins["bytes"] = json!(bytes);
                    ins["size"] = json!(size);
                    Ok(p)
                })
                .is_err()
            );
        }
    }
}
