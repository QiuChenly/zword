//! Adapter for the optional local trace provider. The renderer can select an
//! indexed function and inputs, never an executable, an image path or code bytes.
use crate::{
    engine::{Job, Result, io},
    state::{Prepared, Request, hex},
    trace_protocol::{MAX_REQUEST, MAX_RESPONSE, Reply, Run, Snapshot, VERSION},
};
use serde::Deserialize;
use serde_json::Value;
use std::{
    io::{BufRead, BufReader, Read, Write},
    path::PathBuf,
    process::{Child, Command, Stdio},
    sync::{
        Mutex,
        mpsc::{self, RecvTimeoutError, SyncSender},
    },
    thread,
    time::{Duration, Instant},
};

pub fn supports(image: &Prepared) -> bool {
    image.overview["arch"] == "x86_64" && image.image["format"] == "macho"
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Inputs {
    args: [String; 6],
    steps: usize,
    buffer: Option<Buffer>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Buffer {
    arg: usize,
    hex: String,
}

fn integer(raw: &str) -> Result<u64> {
    let token = raw.trim();
    let unsigned = token.strip_prefix('-').unwrap_or(token);
    let (digits, base) = unsigned
        .strip_prefix("0x")
        .or_else(|| unsigned.strip_prefix("0X"))
        .map_or((unsigned, 10), |n| (n, 16));
    if digits.starts_with('+') || digits.is_empty() {
        return Err("请输入十进制或十六进制整数".into());
    }
    let value = u64::from_str_radix(digits, base).map_err(|_| "参数不是有效的 64 位整数")?;
    if token.starts_with('-') {
        if value > 1 << 63 {
            return Err("负参数超出 64 位范围".into());
        }
        return Ok(value.wrapping_neg());
    }
    Ok(value)
}

fn parse_buffer(b: Buffer) -> Result<(usize, Vec<u8>)> {
    let bytes: String = b.hex.split_ascii_whitespace().collect();
    if b.arg >= 6
        || !(2..=512).contains(&bytes.len())
        || bytes.len() % 2 != 0
        || !bytes.bytes().all(|v| v.is_ascii_hexdigit())
    {
        return Err("缓冲区需要 1 至 256 个十六进制字节及有效的参数序号".into());
    }
    let data = (0..bytes.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&bytes[i..i + 2], 16).map_err(io))
        .collect::<Result<_>>()?;
    Ok((b.arg, data))
}

// Read just the instruction stream of one pinned function. Do not linear-scan
// past RET or submit an adjacent function merely because it shares a page.
fn load(job: &Job, id: &str, pc: &str) -> Result<Vec<(u64, String)>> {
    let view = job.invoke(
        "decompile",
        &[
            id,
            pc,
            "--detail",
            "full",
            "--max-bytes",
            "65536",
            "--budget-ms",
            "5000",
        ],
    )?;
    let pin = crate::function_graph::Pin::from_view(id, &view)
        .filter(|p| p.entry == pc && p.status == "complete")
        .ok_or("需要当前切片中控制流完整、入口明确的函数。请从函数列表选择。")?;
    if !(1..=4096).contains(&pin.instructions) {
        return Err("模拟支持 1 至 4096 条静态指令".into());
    }
    Ok(pin
        .read(job, id)?
        .into_iter()
        .map(|i| (i.address, i.bytes))
        .collect())
}

struct Want {
    binary_id: String,
    entry: u64,
    steps: usize,
}
struct Exchange {
    bytes: Vec<u8>,
    response: SyncSender<Vec<u8>>,
}
struct Worker {
    child: Child,
    input: SyncSender<Exchange>,
    key: Option<(String, u64)>,
}
impl Default for Run {
    fn default() -> Self {
        Self {
            version: VERSION,
            binary_id: String::new(),
            entry: 0,
            code: None,
            args: [0; 6],
            buffer: None,
            steps: 2048,
            checkpoint: None,
            snapshot: None,
        }
    }
}
impl Drop for Worker {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
impl Worker {
    fn start(path: &std::path::Path) -> Result<Self> {
        let mut child = Command::new(path)
            .current_dir("/")
            .env_clear()
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(io)?;
        let mut stdin = child.stdin.take().ok_or("无法写入模拟器")?;
        let mut stdout = BufReader::new(child.stdout.take().ok_or("无法读取模拟器")?);
        let (input, rx) = mpsc::sync_channel::<Exchange>(1);
        let worker = Self {
            child,
            input,
            key: None,
        };
        thread::Builder::new()
            .name("trace-ipc".into())
            .spawn(move || {
                while let Ok(exchange) = rx.recv() {
                    if stdin
                        .write_all(&exchange.bytes)
                        .and_then(|()| stdin.flush())
                        .is_err()
                    {
                        break;
                    }
                    let mut reply = Vec::new();
                    if stdout
                        .by_ref()
                        .take(MAX_RESPONSE)
                        .read_until(b'\n', &mut reply)
                        .is_err()
                        || reply.last() != Some(&b'\n')
                        || exchange.response.send(reply).is_err()
                    {
                        break;
                    }
                }
            })
            .map_err(io)?;
        Ok(worker)
    }
    fn send(&mut self, job: &Job, request: &Run) -> Result<Reply> {
        let mut bytes = serde_json::to_vec(request).map_err(io)?;
        bytes.push(b'\n');
        let want = Want {
            binary_id: request.binary_id.clone(),
            entry: request.entry,
            steps: request.steps,
        };
        self.send_bytes(job, want, bytes)
    }
    fn send_bytes(
        &mut self,
        job: &Job,
        want: Want,
        bytes: Vec<u8>,
    ) -> Result<Reply> {
        if bytes.len() as u64 > MAX_REQUEST {
            return Err("模拟请求超出大小限制".into());
        }
        let (response, rx) = mpsc::sync_channel(1);
        self.input
            .try_send(Exchange { bytes, response })
            .map_err(|_| "模拟模块已退出，请重试")?;
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            job.check()?;
            match rx.recv_timeout(Duration::from_millis(20)) {
                Ok(raw) => {
                    let reply: Reply = serde_json::from_slice(&raw).map_err(io)?;
                    if reply.version != VERSION
                        || reply.binary_id != want.binary_id
                        || reply.entry != want.entry
                        || reply.result.as_ref().is_ok_and(|t| {
                            t.steps.len() > want.steps
                                || t.entry != format!("{:#x}", want.entry)
                        })
                    {
                        return Err("模拟模块版本、切片或入口不匹配".into());
                    }
                    return Ok(reply);
                }
                Err(RecvTimeoutError::Timeout) if Instant::now() < deadline => continue,
                Err(RecvTimeoutError::Timeout) => return Err("模拟超时，已停止该模块".into()),
                Err(RecvTimeoutError::Disconnected) => {
                    return Err("模拟模块未返回有效结果，请重试".into());
                }
            }
        }
    }
}

pub struct Client {
    path: PathBuf,
    worker: Mutex<Option<Worker>>,
}
impl Client {
    pub fn local() -> Result<Self> {
        let path = std::env::current_exe()
            .map_err(io)?
            .with_file_name("zword-unicorn");
        #[cfg(test)]
        let path = std::env::var_os("ZWORD_TEST_TRACE")
            .map(PathBuf::from)
            .unwrap_or(path);
        Ok(Self {
            path,
            worker: Mutex::new(None),
        })
    }
    pub fn available(&self) -> bool {
        self.path.is_absolute() && self.path.is_file() && !self.path.is_symlink()
    }
    #[cfg(test)]
    pub(super) fn stop_test_worker(&self) {
        let mut slot = self.worker.lock().unwrap();
        let worker = slot.as_mut().unwrap();
        worker.child.kill().unwrap();
        worker.child.wait().unwrap();
    }

    pub fn run(&self, job: &Job, image: &Prepared, request: &Request) -> Result<Value> {
        job.check()?;
        if !supports(image) || !self.available() {
            return Err("当前切片没有可用的 x86_64 Mach-O 模拟模块".into());
        }
        let pc = hex(&request.item["address"]).ok_or("请选择函数入口")?;
        let options: Inputs = serde_json::from_str(&request.query).map_err(io)?;
        self.execute(job, image, pc, options, None)
    }

    /// Replay one saved generic snapshot: registers and memory regions are
    /// restored from the recording, then the emulator steps the decoded
    /// function from the breakpoint PC. Manual single-function replay stays
    /// separate in `execute`.
    pub fn replay_snapshot(&self, job: &Job, image: &Prepared, record: &Value) -> Result<Value> {
        let entry_text = hex(&record["entry"]).ok_or("快照缺少入口")?;
        let entry = integer(&entry_text)?;
        let pc_text = hex(&record["pc"]).ok_or("快照缺少断点位置")?;
        let pc = integer(&pc_text)?;
        let snapshot = Snapshot::from_record(record)?;
        for (name, value) in &snapshot.registers {
            if name == "rip" {
                continue;
            }
            if snapshot.registers.len() > 64 {
                return Err("寄存器数量异常".into());
            }
            integer(value).map_err(|_| "寄存器值无效".to_owned())?;
        }
        if snapshot.regions.len() > 4096 {
            return Err("快照区域过多".into());
        }
        for region in &snapshot.regions {
            if region.size == 0
                || region.size > 1 << 30
                || !region.perm.chars().all(|c| matches!(c, 'r' | 'w' | 'x' | '-'))
                || region.data.len() > MAX_REQUEST as usize
                || region.data.len() % 2 != 0
                || !region.data.bytes().all(|b| b.is_ascii_hexdigit())
            {
                return Err("快照内存区域无效".into());
            }
            integer(&format!("{:#x}", region.start)).map_err(|_| "区域地址无效".to_owned())?;
        }
        let _ = pc;
        let steps = crate::state::rows(&record["steps"]).len();
        if !(1..=2048).contains(&steps) {
            return Err("录制步数超出范围".into());
        }
        job.check()?;
        if !supports(image) || !self.available() {
            return Err("模拟模块不可用".into());
        }
        let key = (image.id.clone(), entry);
        let mut slot = self
            .worker
            .try_lock()
            .map_err(|_| "模拟模块正在处理上次请求，请稍后重试")?;
        if let Some(worker) = slot.as_mut()
            && worker.child.try_wait().map_err(io)?.is_some()
        {
            *slot = None;
        }
        let code = if slot.as_ref().and_then(|w| w.key.as_ref()) == Some(&key) {
            None
        } else {
            Some(load(job, &image.id, &entry_text)?)
        };
        job.check()?;
        if slot.is_none() {
            *slot = Some(Worker::start(&self.path)?);
        }
        let worker = slot.as_mut().ok_or("无法启动模拟模块")?;
        let input = Run {
            version: VERSION,
            binary_id: image.id.clone(),
            entry,
            code,
            args: [0; 6],
            buffer: None,
            steps,
            checkpoint: None,
            snapshot: Some(snapshot),
        };
        let mut bytes = serde_json::to_vec(&input).map_err(io)?;
        bytes.push(b'\n');
        if bytes.len() as u64 > MAX_REQUEST {
            return Err("快照超出模拟请求大小限制".into());
        }
        let want = Want {
            binary_id: image.id.clone(),
            entry,
            steps,
        };
        let reply = match worker.send_bytes(job, want, bytes) {
            Ok(r) => r,
            Err(e) => {
                *slot = None;
                return Err(e);
            }
        };
        worker.key = None;
        let result = reply.result?;
        worker.key = Some(key);
        serde_json::to_value(result).map_err(io)
    }

    fn execute(
        &self,
        job: &Job,
        image: &Prepared,
        pc: String,
        options: Inputs,
        checkpoint: Option<crate::trace_protocol::Checkpoint>,
    ) -> Result<Value> {
        job.check()?;
        if !supports(image) || !self.available() {
            return Err("模拟模块不可用".into());
        }
        let entry = integer(&pc)?;
        if !(1..=2048).contains(&options.steps) {
            return Err("模拟步数需为 1 至 2048".into());
        }
        let mut args = [0; 6];
        for (value, token) in args.iter_mut().zip(&options.args) {
            *value = integer(token)?;
        }
        let buffer = options.buffer.map(parse_buffer).transpose()?;
        let key = (image.id.clone(), entry);
        let mut slot = self
            .worker
            .try_lock()
            .map_err(|_| "模拟模块正在处理上次请求，请稍后重试")?;
        if let Some(worker) = slot.as_mut()
            && worker.child.try_wait().map_err(io)?.is_some()
        {
            *slot = None;
        }
        let code = if slot.as_ref().and_then(|w| w.key.as_ref()) == Some(&key) {
            None
        } else {
            Some(load(job, &image.id, &pc)?)
        };
        job.check()?;
        if slot.is_none() {
            *slot = Some(Worker::start(&self.path)?);
        }
        let worker = slot.as_mut().ok_or("无法启动模拟模块")?;
        let input = Run {
            version: VERSION,
            binary_id: image.id.clone(),
            entry,
            code,
            args,
            buffer,
            steps: options.steps,
            checkpoint,
            snapshot: None,
        };
        let reply = match worker.send(job, &input) {
            Ok(r) => r,
            Err(e) => {
                *slot = None;
                return Err(e);
            }
        };
        worker.key = None;
        let result = reply.result?;
        worker.key = Some(key);
        serde_json::to_value(result).map_err(io)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::Engine;
    use serde_json::json;
    use std::sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    };

    #[test]
    fn busy_cancelled_and_unsupported_requests_do_not_start_a_process() {
        let scratch = tempfile::tempdir().unwrap();
        let path = std::env::current_exe().unwrap();
        let engine = Engine::new(path.clone(), scratch.path().to_path_buf()).unwrap();
        let client = Client {
            path,
            worker: Mutex::new(None),
        };
        let epoch = Arc::new(AtomicU64::new(0));
        let job = Job::new(&engine, epoch.clone());
        let request: Request = serde_json::from_value(json!({
            "id":"sample","operation":"trace","item":{"address":"0x10"},
            "query":json!({"args":["0","1","2","3","4","5"],"steps":2}).to_string()
        }))
        .unwrap();
        let mut image = Prepared {
            id: "test".into(),
            image: json!({"format":"macho"}),
            overview: json!({"arch":"arm64"}),
        };
        let slot = client.worker.lock().unwrap();
        assert!(
            client
                .run(&job, &image, &request)
                .unwrap_err()
                .contains("没有可用")
        );
        image.overview["arch"] = json!("x86_64");
        assert!(
            client
                .run(&job, &image, &request)
                .unwrap_err()
                .contains("正在处理")
        );
        epoch.fetch_add(1, Ordering::AcqRel);
        assert_eq!(client.run(&job, &image, &request).unwrap_err(), "cancelled");
        assert!(slot.is_none());
    }
}
