#![forbid(unsafe_code)]
//! Optional native trace provider. The Studio host owns file access and request deadlines.
#[path = "../../trace_protocol.rs"]
mod protocol;
mod x86;
use protocol::{MAX_REQUEST, MAX_RESPONSE, Reply, Run, Trace, VERSION};
use std::io::{self, BufRead, Read, Write};

#[derive(Default)]
struct Provider {
    loaded: Option<(String, u64, x86::Program)>,
}

impl Provider {
    fn trace(&mut self, request: &Run) -> Result<Trace, String> {
        // Manual requests are accepted at v1 and v2; v2 adds snapshot replay.
        // Fields are versioned per request, so a v1 caller's reply is a v1
        // reply.
        if !(protocol::MANUAL_VERSION..=VERSION).contains(&request.version)
            || !(1..=2048).contains(&request.steps)
            || request.binary_id.is_empty()
            || request.binary_id.len() > 256
            || request
                .buffer
                .as_ref()
                .is_some_and(|(n, b)| *n >= 6 || b.is_empty() || b.len() > 256)
        {
            return Err("不支持的模拟请求或协议版本".into());
        }
        if let Some(code) = &request.code {
            self.loaded = None;
            let program = x86::Program::decode(request.entry, code)?;
            self.loaded = Some((request.binary_id.clone(), request.entry, program));
        }
        let Some((id, entry, program)) = &self.loaded else {
            return Err("缺少函数指令".into());
        };
        if id != &request.binary_id || *entry != request.entry {
            return Err("模拟请求与已加载的函数不匹配".into());
        }
        program.execute(request)
    }
}

#[cfg(test)]
mod tests;

fn main() -> io::Result<()> {
    let mut provider = Provider::default();
    let mut input = io::stdin().lock();
    let mut output = io::stdout().lock();
    let mut bytes = Vec::new();
    loop {
        bytes.clear();
        if input
            .by_ref()
            .take(MAX_REQUEST + 1)
            .read_until(b'\n', &mut bytes)?
            == 0
        {
            break;
        }
        if bytes.len() as u64 > MAX_REQUEST || bytes.last() != Some(&b'\n') {
            break;
        }
        let Ok(request) = serde_json::from_slice::<Run>(&bytes) else {
            break;
        };
        let result = provider.trace(&request);
        let response = Reply {
            // Reply with the version the request used; v1 replies keep their
            // v1 shape.
            version: request.version,
            binary_id: request.binary_id,
            entry: request.entry,
            result,
        };
        let encoded = serde_json::to_vec(&response)?;
        if encoded.len() as u64 >= MAX_RESPONSE {
            break;
        }
        output.write_all(&encoded)?;
        output.write_all(b"\n")?;
        output.flush()?;
    }
    Ok(())
}
