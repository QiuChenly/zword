//! The webview sends a typed operation, never a program, argv, or store path.
use serde_json::Value;
use std::{
    ffi::OsStr,
    fs::{self, File},
    io::{Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

pub type Result<T> = std::result::Result<T, String>;
pub fn io(e: impl std::fmt::Display) -> String {
    e.to_string()
}

#[derive(Clone)]
pub struct Engine {
    pub bin: PathBuf,
    pub work: PathBuf,
    pub store: PathBuf,
    pub trace: Arc<crate::trace::Client>,
    pub lab: Option<Arc<crate::live::Lab>>,
}

impl Engine {
    pub fn new(bin: PathBuf, work: PathBuf) -> Result<Self> {
        if !bin.is_file() {
            return Err("找不到内置 zword 引擎，请重新打包应用。".into());
        }
        let mut builder = fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder.recursive(true).create(&work).map_err(io)?;
        // Zword creates its own private store and enforces its path trust policy.
        Ok(Self {
            bin,
            trace: Arc::new(crate::trace::Client::local()?),
            lab: crate::live::Lab::local().map(Arc::new),
            store: work.join("store"),
            work,
        })
    }

    pub fn packaged() -> Result<PathBuf> {
        // Only the staged CLI may run. The image cannot select an executable.
        let sibling = std::env::current_exe().map_err(io)?.with_file_name("zword");
        #[cfg(debug_assertions)]
        {
            let local = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/release/zword");
            if !sibling.is_file() && local.is_file() {
                return local.canonicalize().map_err(io);
            }
        }
        Ok(sibling)
    }
}

pub struct Job<'a> {
    pub engine: &'a Engine,
    epoch: Arc<AtomicU64>,
    initial: u64,
}

impl<'a> Job<'a> {
    pub fn new(engine: &'a Engine, epoch: Arc<AtomicU64>) -> Self {
        let initial = epoch.load(Ordering::Acquire);
        Self {
            engine,
            epoch,
            initial,
        }
    }

    pub fn check(&self) -> Result<()> {
        if self.epoch.load(Ordering::Acquire) != self.initial {
            return Err("cancelled".into());
        }
        Ok(())
    }

    pub fn invoke(&self, verb: &'static str, args: &[&str]) -> Result<Value> {
        self.check()?;
        let mut cmd = Command::new(&self.engine.bin);
        cmd.current_dir(&self.engine.work).arg(verb);
        if verb != "inspect" {
            cmd.arg("--store").arg(&self.engine.store);
        }
        cmd.args(args);
        // Regular scratch files avoid pipe backpressure and bound stdout memory.
        // tempfile() unlinks on close, including timeouts and cancellation.
        let output = tempfile::tempfile_in(&self.engine.work).map_err(io)?;
        let errors = tempfile::tempfile_in(&self.engine.work).map_err(io)?;
        let mut child = cmd
            .stdin(Stdio::null())
            .stdout(output.try_clone().map_err(io)?)
            .stderr(errors.try_clone().map_err(io)?)
            .spawn()
            .map_err(io)?;
        let started = Instant::now();
        let timeout = match verb {
            "prepare" | "sweep-prepare" | "swift-project" | "qt-project" => 600,
            _ => 120,
        };
        let done = loop {
            let limit = || -> Result<()> {
                self.check()?;
                if started.elapsed() > Duration::from_secs(timeout) {
                    return Err(format!("{verb} 超时，请缩小分析范围后重试。"));
                }
                if output.metadata().map_err(io)?.len() > 16 * 1024 * 1024
                    || errors.metadata().map_err(io)?.len() > 1024 * 1024
                {
                    return Err("引擎响应过大，请缩小查询范围。".into());
                }
                Ok(())
            };
            match limit().and_then(|()| child.try_wait().map_err(io)) {
                Ok(Some(status)) => break status,
                Ok(None) => thread::sleep(Duration::from_millis(20)),
                Err(reason) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(reason);
                }
            }
        };
        self.check()?;
        let bytes = read(output, 16 * 1024 * 1024)?;
        let parsed = serde_json::from_slice::<Value>(&bytes);
        if !done.success() {
            let stderr = read(errors, 1024 * 1024).unwrap_or_default();
            let detail = parsed
                .as_ref()
                .ok()
                .and_then(|v| v["message"].as_str().or(v["error"].as_str()))
                .map(str::to_owned)
                .unwrap_or_else(|| String::from_utf8_lossy(&stderr).trim().to_owned());
            return Err(format!(
                "{verb} · {}",
                if detail.is_empty() {
                    done.to_string()
                } else {
                    detail.chars().take(800).collect()
                }
            ));
        }
        parsed.map_err(|e| format!("{verb} 返回的 JSON 无效 · {e}"))
    }
}

fn read(mut file: File, cap: u64) -> Result<Vec<u8>> {
    file.seek(SeekFrom::Start(0)).map_err(io)?;
    let mut buf = Vec::new();
    file.take(cap + 1).read_to_end(&mut buf).map_err(io)?;
    if buf.len() as u64 > cap {
        return Err("响应超出大小上限".into());
    }
    Ok(buf)
}

pub fn text(path: &Path) -> Result<&str> {
    path.to_str().ok_or_else(|| "文件路径需要为 UTF-8".into())
}

/// The executable in a macOS bundle must be a direct child, including after
/// symlink resolution. Refuse special files and directories before invoking CLI.
pub fn resolve_input(path: &Path) -> Result<PathBuf> {
    let full = path.canonicalize().map_err(io)?;
    let file = if full.is_dir() && full.extension() == Some(OsStr::new("app")) {
        let contents = full.join("Contents").canonicalize().map_err(io)?;
        let dir = contents.join("MacOS").canonicalize().map_err(io)?;
        let info = contents.join("Info.plist").canonicalize().map_err(io)?;
        if !contents.starts_with(&full)
            || !dir.starts_with(&contents)
            || !info.starts_with(&contents)
            || !info.is_file()
            || info.metadata().map_err(io)?.len() > 8 * 1024 * 1024
        {
            return Err("应用包结构无效".into());
        }
        let plist = plist::Value::from_file(info).map_err(io)?;
        let name = plist
            .as_dictionary()
            .and_then(|d| d.get("CFBundleExecutable"))
            .and_then(plist::Value::as_string)
            .filter(|v| !v.is_empty() && Path::new(v).file_name() == Some(OsStr::new(v)))
            .ok_or("应用未声明有效的可执行文件")?;
        let binary = dir.join(name).canonicalize().map_err(io)?;
        if binary.parent() != Some(dir.as_path()) {
            return Err("应用的可执行文件不在包内".into());
        }
        binary
    } else {
        full
    };
    if !file.is_file() || file.metadata().map_err(io)?.len() == 0 {
        return Err("请选择非空二进制文件或 macOS 应用".into());
    }
    Ok(file)
}
