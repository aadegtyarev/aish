//! `aish put FILE...` on the server of an `aish ssh` laptop session: each file
//! goes to the laptop's `~/Downloads/aish/<host>/` through the same gateway
//! the models use (docs/UX.md, "Files to the laptop").

use std::ffi::OsString;
use std::path::Path;
use std::time::Duration;

use percent_encoding::{utf8_percent_encode, NON_ALPHANUMERIC};

use super::gateway::PUT_MAX;
use crate::config;

const NOT_CONNECTED: &str =
    "aish put: not in an aish ssh session with the laptop (aish ssh --local)";

/// Send one regular file; the path it got on the laptop.
fn send(port: u16, token: &str, file: &Path) -> Result<String, String> {
    let fail = |e: &dyn std::fmt::Display| format!("{}: {e}", file.display());
    let len = file.metadata().map_err(|e| fail(&e))?;
    if !len.is_file() {
        return Err(fail(&"not a regular file"));
    }
    if len.len() > PUT_MAX {
        return Err(fail(&"over 512 MiB"));
    }
    let name = file.file_name().ok_or_else(|| fail(&"no file name"))?;
    let name = utf8_percent_encode(&name.to_string_lossy(), NON_ALPHANUMERIC).to_string();
    let body = std::fs::File::open(file).map_err(|e| fail(&e))?;
    let agent = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(10))
        .timeout_read(Duration::from_secs(600))
        .build();
    let resp = agent
        .put(&format!("http://127.0.0.1:{port}/put/{name}"))
        .set("Authorization", &format!("Bearer {token}"))
        .set("Content-Length", &len.len().to_string())
        .send(body);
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
    let gw = config::config_path().and_then(|p| aish_llm::live_gateway(&p.parent()?.join("gw")));
    let Some((port, token)) = gw else {
        eprintln!("{NOT_CONNECTED}");
        return 1;
    };
    if files.is_empty() {
        eprintln!("usage: aish put FILE...");
        return 1;
    }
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
