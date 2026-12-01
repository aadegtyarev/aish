//! `aish put FILE...` on the server of an `aish ssh` laptop session: each file
//! goes to the laptop's `~/Downloads/aish/<host>/` through the same gateway
//! the models use (docs/UX.md, "Files to the laptop").

use std::ffi::OsString;
use std::io::Read;
use std::path::Path;
use std::time::Duration;

use percent_encoding::{utf8_percent_encode, NON_ALPHANUMERIC};

use super::gateway::PUT_MAX;
use crate::config;

const NOT_CONNECTED: &str =
    "aish put: not in an aish ssh session with the laptop (aish ssh --local)";

/// Files up to this size are read whole: their metadata size may be wrong (/proc, sysfs, a log).
const SMALL: u64 = 1 << 20;

/// Send one regular file; the path it got on the laptop.
fn send(port: u16, token: &str, file: &Path) -> Result<String, String> {
    let fail = |e: &dyn std::fmt::Display| format!("{}: {e}", file.display());
    let meta = file.metadata().map_err(|e| fail(&e))?;
    if !meta.is_file() {
        return Err(fail(&"not a regular file"));
    }
    let size = meta.len();
    if size > PUT_MAX {
        return Err(fail(&format!("over {} MiB", PUT_MAX >> 20)));
    }
    let name = file.file_name().ok_or_else(|| fail(&"no file name"))?;
    let name = utf8_percent_encode(&name.to_string_lossy(), NON_ALPHANUMERIC).to_string();
    let url = format!("http://127.0.0.1:{port}/put/{name}");
    let agent = aish_llm::agent_for(ureq::AgentBuilder::new(), &url)
        .timeout_connect(Duration::from_secs(10))
        .timeout_read(Duration::from_secs(600))
        .build();
    let req = agent
        .put(&url)
        .set("Authorization", &format!("Bearer {token}"));
    let resp = if size <= SMALL {
        req.send_bytes(&std::fs::read(file).map_err(|e| fail(&e))?)
    } else {
        let body = std::fs::File::open(file).map_err(|e| fail(&e))?;
        req.set("Content-Length", &size.to_string())
            .send(body.take(size))
    };
    match resp {
        Ok(r) => r.into_string().map_err(|e| fail(&e)),
        Err(ureq::Error::Status(code, r)) => Err(fail(&format!(
            "{code} {}",
            r.into_string().unwrap_or_default()
        ))),
        Err(e) => Err(fail(&e)),
    }
}

pub fn run(files: &[OsString]) -> i32 {
    if files.is_empty() {
        eprintln!("{}", crate::llm::help::text("put"));
        return 2;
    }
    if let Some(code) = super::send::run(files) {
        return code;
    }
    let gw = config::config_path().and_then(|p| aish_llm::live_gateway(&p.parent()?.join("gw")));
    let Some((port, token)) = gw else {
        eprintln!("{NOT_CONNECTED}");
        return 1;
    };
    let mut code = 0;
    for f in files {
        match send(port, &token, Path::new(f)) {
            Ok(to) => println!("sent {} → laptop:{to}", Path::new(f).display()),
            Err(e) => {
                eprintln!("aish put: {e}");
                code = 1;
            }
        }
    }
    code
}
