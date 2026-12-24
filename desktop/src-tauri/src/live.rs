//! Generic local LLDB observer adapter. Any x86_64 Mach-O slice the user opened
//! can be launched, stopped at an instruction breakpoint, snapshotted, stepped
//! and replayed; nothing here knows about a particular program.
use crate::{
    engine::{Job, Result, io},
    state::{Prepared, Request, hex, rows},
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    io::{BufRead, BufReader, Read, Write},
    path::{Path, PathBuf},
    process::{Child, ChildStdin, Command, Stdio},
    sync::{Mutex, mpsc},
    thread,
    time::{Duration, Instant},
};

/// Observer replies can carry a process snapshot: region bytes as hex. The
/// observer's own ceiling is 96 MiB of bytes (192 MiB of hex) plus JSON.
const MAX_LINE: u64 = 256 * 1024 * 1024;
/// Snapshot memory budget shared by all regions of one capture. The observer
/// defaults to 32 MiB; the host asks for 24 MiB so the hex snapshot plus
/// metadata fits the emulator's 64 MiB request frame.
const MAX_SNAPSHOT_BYTES: usize = 32 * 1024 * 1024;
const REQUEST_SNAPSHOT_BYTES: u64 = 24 * 1024 * 1024;
const REQUEST_REGION_BYTES: u64 = 8 * 1024 * 1024;
const MAX_REGIONS: usize = 4096;
const MAX_STEPS: usize = 2048;
const MAX_REGISTERS: usize = 64;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Action {
    action: String,
    #[serde(default)]
    session: String,
    #[serde(default, alias = "breakpoint")]
    address: Option<String>,
    recording: Option<String>,
    #[serde(default)]
    label: String,
    #[serde(default)]
    args: Vec<String>,
    #[serde(default)]
    env: Vec<String>,
    steps: Option<u64>,
}

struct Worker {
    session: String,
    file: String,
    child: Child,
    input: ChildStdin,
    output: mpsc::Receiver<Value>,
    phase: String,
    recording: Option<String>,
    label: String,
    entry: String,
    snapshot: Option<Value>,
}
impl Worker {
    fn start(
        dir: &Path,
        job: &Job,
        image: &Prepared,
        path: &Path,
        file: &str,
        action: &Action,
        entry: &str,
    ) -> Result<Self> {
        job.check()?;
        let target = path
            .to_str()
            .ok_or("目标路径需要为 UTF-8")?
            .to_owned();
        let mut child = Command::new(dir.join("Observer"))
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env(
                "LLDB_DEBUGSERVER_PATH",
                "/Applications/Xcode.app/Contents/SharedFrameworks/LLDB.framework/Resources/debugserver",
            )
            .current_dir("/")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(io)?;
        let input = child.stdin.take().ok_or("无法连接 LLDB")?;
        let stdout = child.stdout.take().ok_or("无法读取 LLDB")?;
        let (tx, output) = mpsc::sync_channel(1);
        let mut worker = Self {
            session: action.session.clone(),
            file: file.to_owned(),
            recording: action.recording.clone(),
            label: action.label.clone(),
            entry: entry.to_owned(),
            snapshot: None,
            child,
            input,
            output,
            phase: "launching".into(),
        };
        thread::Builder::new()
            .name("studio-live".into())
            .spawn(move || {
                let mut reader = BufReader::new(stdout);
                loop {
                    let mut bytes = Vec::new();
                    if reader
                        .by_ref()
                        .take(MAX_LINE + 1)
                        .read_until(b'\n', &mut bytes)
                        .is_err()
                        || bytes.len() as u64 > MAX_LINE
                        || bytes.last() != Some(&b'\n')
                    {
                        break;
                    }
                    let Ok(reply) = serde_json::from_slice(&bytes) else {
                        break;
                    };
                    if tx.send(reply).is_err() {
                        break;
                    }
                }
            })
            .map_err(io)?;
        let launch = json!({
            "action":"launch",
            "path":target,
            "args":action.args,
            "env":action.env,
            "entry":entry,
            "binaryId":image.id,
        });
        writeln!(worker.input, "{launch}").map_err(io)?;
        worker.input.flush().map_err(io)?;
        Ok(worker)
    }
    /// One request/reply exchange. The error flag says whether the observer
    /// session can continue: a rejected state transition or an error reply
    /// from a live observer keeps it; a dead or timed-out observer drops it.
    fn exchange(&mut self, job: &Job, action: &Action, lab: &Lab) -> std::result::Result<Value, (String, bool)> {
        let expected = match (&*self.phase, action.action.as_str()) {
            ("launching", "launch") => "ready",
            ("ready", "breakpoint") => "set",
            ("ready" | "stopped", "continue") => "stopped",
            ("ready" | "stopped", "snapshot") => "stopped",
            // Recording starts at a hit breakpoint inside the chosen function,
            // never at the initial loader stop.
            ("stopped", "record") => "recorded",
            _ => return Err(("调试状态已变化，请重新启动".into(), true)),
        };
        if action.action != "launch" {
            let request = match action.action.as_str() {
                "breakpoint" => json!({"action":"breakpoint","address":action.address}),
                "continue" => match &action.address {
                    Some(address) => json!({"action":"continue","address":address}),
                    None => json!({"action":"continue"}),
                },
                "snapshot" => json!({"action":"snapshot","maxTotal":REQUEST_SNAPSHOT_BYTES,"maxRegion":REQUEST_REGION_BYTES}),
                "record" => json!({"action":"record","steps":action.steps.unwrap_or(MAX_STEPS as u64),
                    "maxTotal":REQUEST_SNAPSHOT_BYTES,"maxRegion":REQUEST_REGION_BYTES}),
                other => return Err((format!("不支持的调试操作 {other}"), true)),
            };
            if let Err(e) = writeln!(self.input, "{request}").and_then(|()| self.input.flush()) {
                return Err((e.to_string(), false));
            }
        }
        // Recording a long function can take a while; the observer stops on its
        // own limits. Every other exchange is bounded by one step or a resume.
        let timeout = if action.action == "record" { 90 } else { 60 };
        let deadline = Instant::now() + Duration::from_secs(timeout);
        loop {
            if let Err(e) = job.check() {
                return Err((e, false));
            }
            if lab.cancelled(&self.file, &self.session) {
                return Err(("cancelled".into(), false));
            }
            match self.output.recv_timeout(Duration::from_millis(40)) {
                Ok(value) => {
                    if let Some(error) = value["error"].as_str() {
                        return Err((error.to_owned(), true));
                    }
                    let state = value["state"].as_str().unwrap_or_default();
                    let ok = state == expected
                        || (expected == "stopped" && state == "exited");
                    if !ok {
                        return Err(("调试模块响应无效".into(), false));
                    }
                    // Setting a breakpoint does not change whether the process
                    // is at its initial stop or a hit stop.
                    self.phase = if state == "exited" {
                        "exited".into()
                    } else if expected == "set" {
                        self.phase.clone()
                    } else {
                        expected.into()
                    };
                    return Ok(value);
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    return Err(("调试模块已退出，请检查 Xcode 和 LLDB".into(), false));
                }
                Err(_) if Instant::now() >= deadline => {
                    return Err(("单次调试操作超时".into(), false));
                }
                Err(_) => (),
            }
        }
    }
}
impl Drop for Worker {
    fn drop(&mut self) {
        let _ = writeln!(self.input, "{}", json!({"action":"stop"}));
        let _ = self.input.flush();
        for _ in 0..50 {
            if let Ok(Some(_)) = self.child.try_wait() {
                return;
            }
            thread::sleep(Duration::from_millis(20));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

pub struct Lab {
    dir: PathBuf,
    worker: Mutex<Option<Worker>>,
    stopped: Mutex<std::collections::VecDeque<(String, String)>>,
}
impl Lab {
    pub fn local() -> Option<Self> {
        let dir = std::env::current_exe()
            .ok()?
            .parent()?
            .parent()?
            .join("Resources/Recording");
        #[cfg(test)]
        let dir = std::env::var_os("ZWORD_TEST_LIVE")
            .map(PathBuf::from)
            .unwrap_or(dir);
        if !dir.is_absolute()
            || dir.is_symlink()
            || !dir.join("Observer").is_file()
            || dir.join("Observer").is_symlink()
        {
            return None;
        }
        Some(Self {
            dir,
            worker: Mutex::new(None),
            stopped: Mutex::default(),
        })
    }

    fn address(value: &Value) -> Option<String> {
        hex(value)
    }

    fn registers_ok(v: &Value) -> bool {
        let Some(map) = v.as_object() else { return false };
        !map.is_empty()
            && map.len() <= MAX_REGISTERS
            && map.iter().all(|(name, value)| {
                !name.is_empty()
                    && name.len() <= 16
                    && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
                    && value
                        .as_str()
                        .is_some_and(|s| s.len() <= 18 && hex(&json!(s)).is_some())
            })
    }

    /// Region bytes are hex with an even length; the declared size bounds them.
    fn regions_ok(v: &Value, budget: &mut usize) -> Result<()> {
        let list = v.as_array().ok_or("快照缺少内存区域")?;
        if list.len() > MAX_REGIONS {
            return Err("快照内存区域过多".into());
        }
        for region in list {
            let start = region["start"].as_str().and_then(|s| hex(&json!(s)));
            let size = region["size"].as_u64();
            let perm = region["perm"].as_str().unwrap_or_default();
            let data = region["data"].as_str().unwrap_or_default();
            let (Some(_), Some(size), true, true) = (
                start,
                size,
                perm.len() <= 8 && perm.bytes().all(|b| b"rwx-".contains(&b)),
                data.len() % 2 == 0 && data.bytes().all(|b| b.is_ascii_hexdigit()),
            ) else {
                return Err("快照内存区域无效".into());
            };
            if (data.len() / 2) as u64 > size {
                return Err("快照内存数据超过区域大小".into());
            }
            *budget = budget
                .checked_sub(data.len() / 2)
                .ok_or("快照内存超出上限")?;
        }
        Ok(())
    }

    fn steps_ok(steps: &[Value], pc: &str) -> bool {
        (1..=MAX_STEPS).contains(&steps.len())
            && steps[0]["pc"] == pc
            && steps.iter().all(|step| {
                hex(&step["pc"]).is_some()
                    && step
                        .get("registers")
                        .is_none_or(|r| r.as_object().is_some_and(|m| m.len() <= MAX_REGISTERS))
                    && step
                        .get("changes")
                        .is_none_or(|c| c.as_array().is_some_and(|a| a.len() <= 1024))
            })
    }

    /// Validate one observer reply and stamp host-owned identity fields.
    fn validate(
        mut v: Value,
        image: &Prepared,
        entry: &str,
        recording: bool,
    ) -> Result<Value> {
        if let Some(error) = v["error"].as_str() {
            return Err(error.to_owned());
        }
        match v["state"].as_str() {
            Some("ready") => {
                if !Self::registers_ok(&v["registers"]) || hex(&v["pc"]).is_none() {
                    return Err("调试模块返回的初始状态无效".into());
                }
                if let Some(id) = v["binaryId"].as_str()
                    && id != image.id
                {
                    return Err("调试目标与当前切片不一致".into());
                }
            }
            Some("set") => {
                let address = Self::address(&v["address"]).ok_or("断点地址无效")?;
                let locations = v["locations"].as_u64().ok_or("断点位置无效")?;
                if locations > 64 {
                    return Err("断点位置过多".into());
                }
                v["address"] = json!(address);
            }
            Some("stopped") => {
                if hex(&v["pc"]).is_none() {
                    return Err("停止位置无效".into());
                }
                if v.get("registers").is_some() && !Self::registers_ok(&v["registers"]) {
                    return Err("快照寄存器无效".into());
                }
                if v.get("regions").is_some() {
                    let mut budget = MAX_SNAPSHOT_BYTES;
                    Self::regions_ok(&v["regions"], &mut budget)?;
                    Self::mark_code(&mut v);
                }
            }
            Some("recorded") if recording => {
                if !Self::registers_ok(&v["registers"]) {
                    return Err("录制寄存器无效".into());
                }
                let mut budget = MAX_SNAPSHOT_BYTES;
                Self::regions_ok(&v["regions"], &mut budget)?;
                Self::mark_code(&mut v);
                let pc = hex(&v["pc"]).ok_or("录制缺少断点位置")?;
                if !Self::steps_ok(rows(&v["steps"]), &pc) {
                    return Err("录制数据无效".into());
                }
                if let Some(id) = v["binaryId"].as_str()
                    && id != image.id
                {
                    return Err("录制目标与当前切片不一致".into());
                }
                if let Some(e) = v["entry"].as_str()
                    && hex(&json!(e)).as_deref() != Some(entry)
                {
                    return Err("录制入口与当前函数不一致".into());
                }
                if v["stopReason"].as_str().is_none() {
                    v["stopReason"] = json!("limit");
                }
            }
            Some("recorded") => return Err("录制数据无效".into()),
            Some("exited") => {
                if let Some(status) = v["exitStatus"].as_i64()
                    && !(0..=255).contains(&status)
                {
                    return Err("退出状态无效".into());
                }
            }
            _ => return Err("调试模块响应无效".into()),
        }
        v["binaryId"] = json!(image.id);
        if matches!(v["state"].as_str(), Some("recorded")) {
            v["entry"] = json!(entry);
        }
        Ok(v)
    }

    /// Executable regions from the recorder's permission string are marked as
    /// code so a replay can compare their recorded bytes with the file.
    fn mark_code(v: &mut Value) {
        if let Some(regions) = v["regions"].as_array_mut() {
            for region in regions {
                let exec = region["perm"]
                    .as_str()
                    .is_some_and(|perm| perm.contains('x'));
                region["code"] = json!(exec);
            }
        }
    }

    fn cancelled(&self, file: &str, session: &str) -> bool {
        crate::state::lock(&self.stopped)
            .iter()
            .any(|(f, s)| f == file && s == session)
    }
    pub fn close(&self, file: Option<&str>) {
        if let Ok(mut slot) = self.worker.try_lock()
            && slot
                .as_ref()
                .is_some_and(|w| file.is_none_or(|id| id == w.file))
        {
            *slot = None;
        }
    }

    pub fn handle(&self, job: &Job, image: &Prepared, path: &Path, r: &Request) -> Result<Value> {
        let a: Action = serde_json::from_str(&r.query).map_err(io)?;
        if a.session.len() > 64
            || !a
                .session
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        {
            return Err("调试会话无效".into());
        }
        if a.args.len() > 64
            || a.args.iter().any(|s| s.len() > 4096 || s.contains('\0'))
            || a.env.len() > 64
            || a
                .env
                .iter()
                .any(|s| s.len() > 4096 || s.contains('\0') || !s.contains('='))
            || a.label.len() > 320
        {
            return Err("调试参数无效".into());
        }
        let project = crate::recordings::project_key(path);
        let records = crate::recordings::Records::new(&job.engine.work, &project, &image.id)?;
        let entry = hex(&r.item["address"])
            .or_else(|| a.address.as_deref().and_then(|s| hex(&json!(s))))
            .unwrap_or_default();
        match a.action.as_str() {
            "list" => {
                return Ok(json!({"state":"list","recordings":records.list()?}));
            }
            "get" => {
                return records.get(a.recording.as_deref());
            }
            "replay" => {
                let id = a.recording.as_deref().ok_or("请选择一条录制")?;
                let mut v = records.get(Some(id))?;
                if v["state"] != "recorded" {
                    return Err("找不到这条录制，或它不属于当前版本".into());
                }
                if !crate::trace::supports(image) || !job.engine.trace.available() {
                    return Err("当前切片没有可用的 x86_64 Mach-O 模拟模块".into());
                }
                Self::validate_record(&v, image)?;
                let trace = job.engine.trace.replay_snapshot(job, image, &v)?;
                v["replay"] = compare(&v, &trace)?;
                return Ok(v);
            }
            "stop" => {
                let mut stopped = crate::state::lock(&self.stopped);
                stopped.push_back((r.id.clone(), a.session.clone()));
                if stopped.len() > 64 {
                    stopped.pop_front();
                }
                drop(stopped);
                let mut slot = crate::state::lock(&self.worker);
                if slot
                    .as_ref()
                    .is_some_and(|w| w.session == a.session && w.file == r.id)
                {
                    *slot = None;
                }
                return Ok(json!({"state":"exited"}));
            }
            _ => {}
        }
        let mut slot = self
            .worker
            .try_lock()
            .map_err(|_| "调试器仍在处理前一次请求")?;
        if self.cancelled(&r.id, &a.session) {
            return Err("cancelled".into());
        }
        let owned = slot
            .as_ref()
            .is_some_and(|w| w.session == a.session && w.file == r.id);
        // A `snapshot` without a live worker reads the saved record: this is
        // how the workbench lists and reopens recordings on mount.
        if a.action == "snapshot" && !owned {
            let v = records.get(a.recording.as_deref())?;
            if v["state"] == "recorded" {
                Self::validate_record(&v, image)?;
            }
            return Ok(v);
        }
        if a.session.is_empty() {
            return Err("缺少调试会话".into());
        }
        if a.action == "launch" {
            if slot.is_some() {
                return Err("已有调试会话，请先结束调试".into());
            }
            if !crate::trace::supports(image) {
                return Err("仅支持本机 x86_64 Mach-O 切片的调试与回放".into());
            }
            if a.recording.is_some() {
                records.get(a.recording.as_deref())?;
            }
            if entry.is_empty() {
                return Err("缺少当前函数入口".into());
            }
            let mut worker = Worker::start(&self.dir, job, image, path, &r.id, &a, &entry)?;
            let reply = worker.exchange(job, &a, self);
            match reply {
                Ok(v) => {
                    let v = Self::validate(v, image, &entry, false)?;
                    *slot = Some(worker);
                    return Ok(v);
                }
                Err((e, _)) => return Err(e),
            }
        }
        if !owned {
            return Err("调试会话已结束，请重新启动".into());
        }
        if a.action == "breakpoint"
            && hex(&json!(a.address.clone().unwrap_or_default())).is_none()
        {
            return Err("请选择有效的指令断点地址".into());
        }
        if a.action == "continue"
            && let Some(address) = &a.address
            && hex(&json!(address)).is_none()
        {
            return Err("请选择有效的指令断点地址".into());
        }
        let worker = slot.as_mut().ok_or("请先启动 LLDB")?;
        let recording = worker.recording.clone();
        let label = worker.label.clone();
        let worker_entry = worker.entry.clone();
        let reply = worker.exchange(job, &a, self);
        let mut v = match reply {
            Ok(v) => Self::validate(v, image, &worker_entry, a.action == "record"),
            Err((e, keep)) => {
                if !keep {
                    *slot = None;
                }
                return Err(e);
            }
        };
        // Keep the last captured snapshot so a recording reply without its own
        // starting image can fall back to it.
        if let Ok(snapshot) = &v
            && a.action == "snapshot"
            && snapshot["state"] == "stopped"
        {
            worker.snapshot = Some(snapshot.clone());
        }
        if let Ok(record) = &mut v
            && a.action == "record"
            && record["state"] == "recorded"
            && record.get("regions").is_none()
            && let Some(snapshot) = &worker.snapshot
        {
            record["regions"] = snapshot["regions"].clone();
            record["truncated"] = snapshot["truncated"].clone();
        }
        if v.is_err()
            || v
                .as_ref()
                .is_ok_and(|v| matches!(v["state"].as_str(), Some("recorded" | "exited")))
        {
            *slot = None;
        }
        let mut v = v?;
        job.check()?;
        if a.action == "record" && v["state"] == "recorded" {
            if self.cancelled(&r.id, &a.session) {
                return Err("cancelled".into());
            }
            records.save(&mut v, recording.as_deref(), &label)?;
        }
        Ok(v)
    }

    /// A saved record has no live worker; validate it the same way as a reply.
    fn validate_record(v: &Value, image: &Prepared) -> Result<()> {
        if v["binaryId"] != image.id {
            return Err("录制属于另一个构建".into());
        }
        if !Self::registers_ok(&v["registers"]) {
            return Err("录制寄存器无效".into());
        }
        let mut budget = MAX_SNAPSHOT_BYTES;
        Self::regions_ok(&v["regions"], &mut budget)?;
        let pc = hex(&v["pc"]).ok_or("录制缺少断点位置")?;
        if !Self::steps_ok(rows(&v["steps"]), &pc) {
            return Err("录制数据无效".into());
        }
        Ok(())
    }
}

fn number(v: &Value) -> Option<u64> {
    let s = v.as_str()?;
    let digits = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X"))?;
    if digits.is_empty() || digits.len() > 16 {
        return None;
    }
    u64::from_str_radix(digits, 16).ok()
}

/// Arithmetic and direction flags. The emulator only models these; other
/// rflags bits (IF, ID, RF) are not part of the executed dataflow.
const FLAG_MASK: u64 = 0x8d5;

fn register_map(v: &Value) -> std::collections::BTreeMap<String, u64> {
    let mut out = std::collections::BTreeMap::new();
    if let Some(map) = v.as_object() {
        for (name, value) in map {
            // The recorder includes the instruction pointer; the emulator's
            // PC sequence is compared separately.
            if name == "rip" {
                continue;
            }
            if let Some(n) = number(value) {
                out.insert(name.clone(), if name == "rflags" { n & FLAG_MASK } else { n });
            }
        }
    }
    out
}

/// Registers whose value differs between two recorded full register maps.
fn diff_registers(
    before: &std::collections::BTreeMap<String, u64>,
    after: &std::collections::BTreeMap<String, u64>,
) -> std::collections::BTreeMap<String, u64> {
    after
        .iter()
        .filter(|(name, value)| before.get(*name) != Some(*value))
        .map(|(name, value)| (name.clone(), *value))
        .collect()
}

/// Compare recorded LLDB steps with an emulator replay from the same snapshot.
/// A step matches when its PC agrees, the set of registers that changed and
/// their values agree, and every recorded memory write is performed.
fn compare(v: &Value, trace: &Value) -> Result<Value> {
    let expected = rows(&v["steps"]);
    let actual = rows(&trace["steps"]);
    let mut previous = register_map(&v["registers"]);
    let mut matched = 0;
    let mut steps = Vec::with_capacity(actual.len());
    for (i, step) in actual.iter().enumerate() {
        let mut same = false;
        if let Some(want) = expected.get(i)
            && hex(&step["pc"]) == hex(&want["pc"])
        {
            let after = register_map(&want["registers"]);
            let recorded_changes = diff_registers(&previous, &after);
            let replay_changes = register_map(&step["changes"]);
            let regs_ok = recorded_changes.len() == replay_changes.len()
                && recorded_changes
                    .iter()
                    .all(|(name, value)| replay_changes.get(name) == Some(value));
            let writes_ok = want["changes"].as_array().is_none_or(|changes| {
                changes.iter().all(|change| {
                    if change["op"] != "write" {
                        return true;
                    }
                    rows(&step["memory"]).iter().any(|m| {
                        m["op"] == "write"
                            && number(&m["address"]) == number(&change["address"])
                            && m["size"] == change["size"]
                            && number(&m["value"]) == number(&change["value"])
                    })
                })
            });
            same = regs_ok && writes_ok;
            if same && matched == i {
                previous = after;
            }
        }
        if same && matched == i {
            matched += 1;
        }
        steps.push(json!({"pc":step["pc"],"changes":step["changes"],"memory":step["memory"],"matched":same}));
    }
    let stop = trace["stop"].as_str().unwrap_or_default();
    let recorded_stop = v["stopReason"].as_str().unwrap_or("limit");
    let stop_agrees = match recorded_stop {
        "returned" | "return" => stop == "returned",
        "limit" => matches!(stop, "limit" | "returned"),
        "exit" | "exited" => matches!(stop, "external" | "returned" | "limit"),
        _ => false,
    };
    let equal = matched == expected.len() && matched == actual.len() && stop_agrees;
    let detail = if equal {
        format!("从断点快照恢复后逐步对照 {matched} 步，指令位置、变化寄存器和内存写入均一致")
    } else if matched < expected.len().max(actual.len()) {
        format!("第 {} 步首次出现指令、寄存器或内存差异", matched + 1)
    } else if !stop_agrees {
        format!("停止原因不一致：录制为 {recorded_stop}，模拟为 {stop}")
    } else {
        "模拟步数与录制不一致".into()
    };
    let mut path = trace["path"].clone();
    if let Some(lines) = path["statements"].as_array_mut() {
        lines.retain_mut(|line| {
            let Some(k) = line["step"].as_u64() else {
                return false;
            };
            (k as usize) < matched
        });
    }
    let mut replay = json!({
        "matched":matched,
        "total":expected.len(),
        "actual":actual.len(),
        "equal":equal,
        "detail":detail,
        "steps":steps,
        "path":path,
        "stop":stop,
    });
    if !trace["snapshot"].is_null() {
        replay["snapshot"] = trace["snapshot"].clone();
    }
    if let Some(final_regs) = trace.get("final") {
        replay["final"] = final_regs.clone();
    }
    Ok(replay)
}
