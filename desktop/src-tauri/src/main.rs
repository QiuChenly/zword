#![forbid(unsafe_code)]
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
mod cpp_view;
mod engine;
mod function_graph;
mod live;
mod project;
mod query;
mod recordings;
mod state;
#[cfg(test)]
mod tests;
mod trace;
#[path = "../../trace_protocol.rs"]
mod trace_protocol;

use engine::{Engine, Job, Result, io, text};
use serde_json::Value;
use state::{Host, Operation, Request};
use std::{
    path::PathBuf,
    sync::{Arc, atomic::Ordering},
};
use tauri::{DragDropEvent, Manager, WindowEvent};

mod type_library;

#[tauri::command]
async fn type_packs() -> Result<Vec<String>> {
    tauri::async_runtime::spawn_blocking(type_library::packs)
        .await
        .map_err(io)
}

#[tauri::command]
async fn type_help(name: String, arch: String, pack: Option<String>) -> Result<Vec<Value>> {
    if pack
        .as_deref()
        .is_some_and(|key| key.len() > 256 || key.chars().any(char::is_control))
        || name.len() > 1024
        || arch.len() > 48
        || name.chars().any(char::is_control)
        || arch.chars().any(char::is_control)
    {
        return Err("类型或架构名称无效。".into());
    }
    tauri::async_runtime::spawn_blocking(move || {
        crate::type_library::lookup(&name, &arch, pack.as_deref())
    })
    .await
    .map_err(io)
}

#[tauri::command]
async fn open_input(path: Option<String>, host: tauri::State<'_, Arc<Host>>) -> Result<Value> {
    let host = host.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let path = if let Some(path) = path {
            PathBuf::from(path)
        } else {
            let chosen = rfd::FileDialog::new()
                .set_title("选择二进制文件或应用")
                .pick_file()
                .ok_or("cancelled")?;
            host.allow(chosen.clone());
            chosen
        };
        host.open(&path)
    })
    .await
    .map_err(io)?
}

#[tauri::command]
async fn analyze(request: Request, host: tauri::State<'_, Arc<Host>>) -> Result<Value> {
    let host = host.inner().clone();
    let input = host.session(&request.id)?;
    if matches!(request.operation, Operation::Cancel) {
        input.cancel(&request)?;
        if request.scope.is_none()
            && let Some(lab) = &host.engine.lab
        {
            lab.close(Some(&request.id));
        }
        return Ok(Value::String("cancelled".into()));
    }
    let query_limit = match request.operation {
        Operation::Trace => 2048,
        Operation::Debug => 64 * 1024,
        _ => 512,
    };
    if request.query.len() > query_limit
        || request.query.contains('\0')
        || request.offset > 100_000_000
        || request
            .method
            .as_ref()
            .is_some_and(|m| m.len() > 512 || m.contains('\0'))
    {
        return Err("查询参数超过允许范围。".into());
    }
    let (selector, target) = input.select(request.slice.as_deref())?;
    // Capture before queueing, including when an export still needs preparation.
    let (epoch, generation) = input.begin(&selector, &request)?;
    tauri::async_runtime::spawn_blocking(move || {
        let job = Job::new(&host.engine, epoch.clone());
        if epoch.load(Ordering::Acquire) != generation {
            return Err("cancelled".into());
        }
        let report = |operation: &str, stage: u8, total: u8, detail: &str| {
            if job.check().is_ok()
                && let Some(emit) = &host.progress
            {
                emit(serde_json::json!({
                    "id": request.id,
                    "slice": request.slice.as_deref().unwrap_or_default(),
                    "operation": operation,
                    "taskId": request.task_id,
                    "stage": stage,
                    "total": total,
                    "detail": detail,
                }));
            }
        };
        let prepared = target.prepare(&job, &input, &selector, |stage, label| {
            if matches!(request.operation, Operation::Prepare) {
                report("prepare", stage, 4, label);
            }
        })?;
        job.check()?;
        let result = match request.operation {
            Operation::Prepare => {
                let mut overview = prepared.overview.clone();
                if trace::supports(&prepared) && host.engine.trace.available() {
                    overview["traceBackend"] = Value::String("Unicorn".into());
                }
                overview
            }
            Operation::Trace => host.engine.trace.run(&job, &prepared, &request)?,
            Operation::Debug => host
                .engine
                .lab
                .as_ref()
                .ok_or("未安装 LLDB 调试模块")?
                .handle(&job, &prepared, &input.path, &request)?,
            Operation::List => query::list(&job, &target, &prepared, &request)?,
            Operation::View => query::view(&job, &target, &prepared, &request)?,
            Operation::Export => {
                let verb = match request.section.as_str() {
                    "swift" | "objc" => "swift-project",
                    "qt" => "qt-project",
                    _ => return Err("请选择 Swift 或 Qt 工程。".into()),
                };
                report("export", 1, 3, "等待选择导出目录");
                // The native picker blocks until dismissed. A cancelled selection
                // must not start an export, even if the user confirms the folder.
                job.check()?;
                let chosen = rfd::FileDialog::new()
                    .set_title("将新工程保存到目录")
                    .pick_folder()
                    .ok_or("cancelled")?;
                job.check()?;
                let folder = chosen.join(format!(
                    "{}-{}-{}",
                    input.name,
                    request.section,
                    prepared.overview["arch"].as_str().unwrap_or("native")
                ));
                let output = text(&folder)?;
                let mut args = vec![
                    &prepared.id[..],
                    "--budget-ms",
                    "180000",
                    "--output",
                    output,
                ];
                let method;
                let filter;
                if !request.query.is_empty() {
                    filter = format!("--filter={}", request.query);
                    args.push(&filter);
                }
                if let Some(ref name) = request.method {
                    method = format!("--method={name}");
                    args.push(&method);
                }
                report("export", 2, 3, "生成声明、方法与关联索引");
                let result = job.invoke(verb, &args)?;
                report("export", 3, 3, "检查已保存的工程");
                if result["binary_id"] != prepared.id || !folder.join("index.json").is_file() {
                    return Err("导出未完成，请检查目录后重试。".into());
                }
                Value::String(output.to_string())
            }
            Operation::Cancel => unreachable!(),
        };
        job.check()?;
        Ok(result)
    })
    .await
    .map_err(io)?
}

fn main() {
    tauri::Builder::default()
        .setup(|app| {
            let engine = Engine::new(
                Engine::packaged()?,
                app.path().app_cache_dir()?.join("engine"),
            )?;
            use tauri::Emitter;
            let mut host = Host::new(engine);
            let app_handle = app.handle().clone();
            host.progress = Some(Box::new(move |event| {
                let _ = app_handle.emit("analysis-progress", event);
            }));
            app.manage(Arc::new(host));
            Ok(())
        })
        .on_webview_event(|webview, event| {
            if let tauri::WebviewEvent::DragDrop(DragDropEvent::Drop { paths, .. }) = event
                && paths.len() == 1
                && let Some(host) = webview.try_state::<Arc<Host>>()
            {
                host.allow(paths[0].clone());
            }
        })
        .on_window_event(|window, event| {
            let Some(host) = window.try_state::<Arc<Host>>() else {
                return;
            };
            match event {
                WindowEvent::DragDrop(DragDropEvent::Drop { paths, .. }) if paths.len() == 1 => {
                    host.allow(paths[0].clone())
                }
                WindowEvent::Destroyed => host.cancel_all(),
                _ => {}
            }
        })
        .invoke_handler(tauri::generate_handler![
            open_input, analyze, type_help, type_packs
        ])
        .run(tauri::generate_context!())
        .expect("unable to start Zword desktop");
}
