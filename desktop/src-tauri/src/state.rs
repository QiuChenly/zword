use crate::{
    engine::{Engine, Job, Result, io, resolve_input, text},
    project::Project,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::{HashMap, VecDeque},
    fs,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, MutexGuard,
        atomic::{AtomicU64, Ordering},
    },
};

#[derive(Debug, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Operation {
    Prepare,
    List,
    View,
    Export,
    Cancel,
}

#[derive(Debug, Deserialize)]
pub struct Request {
    pub id: String,
    pub slice: Option<String>,
    pub operation: Operation,
    #[serde(default)]
    pub section: String,
    #[serde(default)]
    pub view: String,
    #[serde(default)]
    pub item: Value,
    #[serde(default)]
    pub query: String,
    #[serde(default)]
    pub offset: usize,
    pub limit: Option<usize>,
    pub method: Option<String>,
}

pub struct Host {
    pub engine: Engine,
    pub progress: Option<Box<dyn Fn(Value) + Send + Sync>>,
    grants: Mutex<VecDeque<PathBuf>>,
    files: Mutex<VecDeque<Arc<Input>>>,
    counter: AtomicU64,
}

pub struct Input {
    pub id: String,
    pub path: PathBuf,
    pub name: String,
    pub inspection: Value,
    pub epoch: Arc<AtomicU64>,
    slices: Mutex<HashMap<String, Arc<Target>>>,
}

#[derive(Default)]
pub struct Target {
    pub prepared: Mutex<Option<Arc<Prepared>>>,
    pub functions: Mutex<Option<String>>,
    pub swift: Mutex<Option<Arc<Project>>>,
    pub qt: Mutex<Option<Arc<Project>>>,
    /// Only engine-proven accesses. Keys are (class descriptor, IMP) in this slice.
    pub accesses: Mutex<HashMap<(String, String), Value>>,
}

pub struct Prepared {
    pub id: String,
    pub overview: Value,
    pub image: Value,
}

pub fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

pub fn hex(value: &Value) -> Option<String> {
    let n = match value.as_str() {
        Some(s) => u64::from_str_radix(
            s.strip_prefix("0x")
                .or_else(|| s.strip_prefix("0X"))
                .unwrap_or(s),
            16,
        )
        .ok()?,
        None => value.as_u64()?,
    };
    Some(format!("0x{n:x}"))
}

pub fn rows(value: &Value) -> &[Value] {
    value.as_array().map(Vec::as_slice).unwrap_or(&[])
}

fn slice_info(v: &Value) -> Value {
    let name = match (
        v["cpu_type"].as_u64(),
        v["cpu_subtype"].as_u64().map(|t| t & 255),
    ) {
        (Some(0x01000007), Some(8)) => "x86_64h",
        (Some(0x01000007), _) => "x86_64",
        (Some(0x0100000c), Some(2)) => "arm64e",
        (Some(0x0100000c), _) => "arm64",
        (Some(7), _) => "i386",
        (Some(12), _) => "arm",
        (Some(18), _) => "ppc",
        _ => "unknown",
    };
    // Numeric selectors stay unique even if an image contains two similar subtypes.
    json!({"id": v["index"].to_string(),"name":name,"size":v["size"]})
}

impl Host {
    pub fn new(engine: Engine) -> Self {
        let grants = fs::read(engine.work.join("opened.json"))
            .ok()
            .filter(|bytes| bytes.len() < 256 * 1024)
            .and_then(|bytes| serde_json::from_slice::<VecDeque<PathBuf>>(&bytes).ok())
            .unwrap_or_default();
        Self {
            engine,
            progress: None,
            grants: Mutex::new(grants),
            files: Mutex::new(VecDeque::new()),
            counter: AtomicU64::new(1),
        }
    }

    // Only the native dialog, the native window's drop event, and the OS
    // Open With handler call this. Renderer-supplied paths cannot grant access.
    pub fn allow(&self, path: PathBuf) {
        let mut paths = lock(&self.grants);
        paths.retain(|p| p != &path);
        paths.push_front(path);
        paths.truncate(32);
    }

    pub fn open(&self, path: &Path) -> Result<Value> {
        if !lock(&self.grants).contains(&path.to_owned()) {
            return Err("请将文件拖入窗口或从系统对话框重新选择。".into());
        }
        let file = resolve_input(path)?;
        let epoch = Arc::new(AtomicU64::new(0));
        let inspection = Job::new(&self.engine, epoch.clone())
            .invoke("inspect", &[text(&file)?, "--limit", "256"])?;
        if inspection.get("image").is_none() && inspection.pointer("/fat/slices").is_none() {
            return Err(format!(
                "此视图需要本机可执行映像，检测到 {}。",
                inspection["kind"].as_str().unwrap_or("未知文件")
            ));
        }
        let slices: Vec<_> = rows(&inspection["fat"]["slices"])
            .iter()
            .map(slice_info)
            .collect();
        let id = format!("file-{}", self.counter.fetch_add(1, Ordering::Relaxed));
        let name = path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .to_string();
        let answer = json!({"id":id,"name":name,"path":path,"size":file.metadata().map_err(io)?.len(),"slices":slices});
        let input = Arc::new(Input {
            id,
            path: file,
            name,
            epoch,
            inspection,
            slices: Mutex::new(HashMap::new()),
        });
        {
            let mut files = lock(&self.files);
            files.push_front(input);
            if files.len() > 8
                && let Some(retired) = files.pop_back()
            {
                retired.epoch.fetch_add(1, Ordering::AcqRel);
            }
        }
        if let Ok(mut pending) = tempfile::NamedTempFile::new_in(&self.engine.work) {
            let granted = lock(&self.grants);
            if serde_json::to_writer(&mut pending, &*granted).is_ok() {
                let _ = pending.persist(self.engine.work.join("opened.json"));
            }
        }
        Ok(answer)
    }

    pub fn session(&self, id: &str) -> Result<Arc<Input>> {
        lock(&self.files)
            .iter()
            .find(|f| f.id == id)
            .cloned()
            .ok_or_else(|| "分析会话已结束，请重新打开文件。".into())
    }

    pub fn cancel_all(&self) {
        for f in lock(&self.files).iter() {
            f.epoch.fetch_add(1, Ordering::AcqRel);
        }
    }
}

impl Input {
    pub fn select(&self, requested: Option<&str>) -> Result<(String, Arc<Target>)> {
        let available = rows(&self.inspection["fat"]["slices"]);
        let selector = match (requested, available) {
            (None, []) => String::new(),
            (None, [one]) => one["index"].to_string(),
            (Some(s), _)
                if let Ok(i) = s.parse::<u64>()
                    && available.iter().any(|v| v["index"] == i) =>
            {
                i.to_string()
            }
            _ => return Err("请选择文件中存在的架构。".into()),
        };
        let mut slices = lock(&self.slices);
        if !slices.contains_key(&selector) && slices.len() >= 8 {
            return Err("同时打开的架构数已达上限，请重新打开文件。".into());
        }
        Ok((
            selector.clone(),
            slices.entry(selector).or_default().clone(),
        ))
    }
}

impl Target {
    pub fn prepare(
        &self,
        job: &Job,
        input: &Input,
        slice: &str,
        progress: impl Fn(u8, &str),
    ) -> Result<Arc<Prepared>> {
        let mut prepared = lock(&self.prepared);
        job.check()?;
        if let Some(p) = prepared.as_ref() {
            return Ok(p.clone());
        }
        let mut args = vec![text(&input.path)?, "--wait"];
        if !slice.is_empty() {
            args.extend(["--image", slice]);
        }
        progress(1, "正在建立函数与交叉引用索引");
        let result = job.invoke("prepare", &args)?;
        progress(2, "正在核对目标架构与映像区段");
        let id = result["binary_id"]
            .as_str()
            .filter(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()))
            .ok_or("引擎没有返回有效的文件标识。")?
            .to_string();
        let image = if slice.is_empty() {
            input.inspection["image"].clone()
        } else {
            let container = result["image_selection"]["container_binary_id"]
                .as_str()
                .ok_or("缺少通用映像标识。")?;
            let info = job.invoke("macho-slice-select", &[container, slice])?;
            if info["binary_id"] != id {
                return Err("架构视图与索引不匹配。".into());
            }
            info["image"].clone()
        };
        let mut counts = json!({"functions":result["function_index"]["functions"], "references":result["reference_index"]["references"], "segments":rows(&image["segments"]).len()});
        progress(3, "正在读取字符串索引");
        if let Ok(strings) = job.invoke("strings", &[&id, "--limit", "1"]) {
            counts["strings"] = strings["total"].clone();
        }
        progress(4, "正在汇总类型与映像信息");
        if image["format"] == "macho"
            && let Ok(summary) = job.invoke("metadata", &[&id, "--kind", "summary"])
        {
            counts["swift"] = summary["swift"]["types"].clone();
            counts["objc"] = summary["objc"]["classes"].clone();
        }
        job.check()?;
        counts.as_object_mut().unwrap().retain(|_, v| v.is_u64());
        let warnings = warnings(&result);
        let partial = result["function_index"]["status"] == "partial"
            || result["reference_index"]["status"] == "partial";
        let overview = json!({"name":input.name,"binaryId":id,"arch":result["image_selection"]["architecture"].as_str().unwrap_or_else(||image["architecture"].as_str().unwrap_or("unknown")),
            "format":image["format"].as_str().unwrap_or("unknown"),"entry":hex(&image["entry"]),"counts":counts,"warnings":warnings,"status":if partial {"partial"} else {"ready"}});
        let value = Arc::new(Prepared {
            id,
            image,
            overview,
        });
        *prepared = Some(value.clone());
        Ok(value)
    }
}

pub fn warnings(v: &Value) -> Vec<String> {
    let mut out = Vec::new();
    for path in [
        "/warnings",
        "/function_index/completeness/reasons",
        "/reference_index/completeness/reasons",
        "/partial_reasons/decompilation/diagnostics",
        "/decompilation/diagnostics",
    ] {
        if let Some(list) = v.pointer(path) {
            for row in rows(list).iter().take(8) {
                if let Some(msg) = row
                    .as_str()
                    .or(row["warning"].as_str())
                    .or(row["message"].as_str())
                    .or(row["why"].as_str())
                    .or(row["reason"].as_str())
                {
                    let text = msg.chars().take(360).collect::<String>();
                    if !out.contains(&text) {
                        out.push(text);
                    }
                }
            }
        }
    }
    out
}
