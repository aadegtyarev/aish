//! Questions to the model server itself: context size and load state
//! (llama.cpp), and the OpenAI-format embeddings call.

use std::time::Duration;

use serde_json::Value;

use crate::{agent_for, authorize, map_err, Endpoint, Error};

fn get(url: &str) -> ureq::Request {
    agent_for(ureq::AgentBuilder::new(), url).build().get(url)
}

fn get_json(req: ureq::Request, key: &Option<String>, timeout: Duration) -> Result<Value, Error> {
    let r = authorize(req.timeout(timeout), key)
        .call()
        .map_err(map_err)?;
    let s = r.into_string().map_err(|e| Error::Connect(e.to_string()))?;
    serde_json::from_str(&s).map_err(|e| Error::Api(e.to_string()))
}

/// `GET {url}/models`.
fn models(url: &str, key: &Option<String>, timeout: Duration) -> Result<Value, Error> {
    let url = format!("{}/models", url.trim_end_matches('/'));
    get_json(get(&url), key, timeout)
}

/// The model ids the server offers.
pub fn list_models(
    url: &str,
    key: &Option<String>,
    timeout: Duration,
) -> Result<Vec<String>, Error> {
    let v = models(url, key, timeout)?;
    let ids = v["data"].as_array().into_iter().flatten();
    Ok(ids
        .filter_map(|m| m["id"].as_str().map(str::to_owned))
        .collect())
}

/// `POST <url>/embeddings` (OpenAI format): one vector per input, in order;
/// any failure (or a wrong count) is `None`.
pub fn embed(ep: &Endpoint, input: &[String]) -> Option<Vec<Vec<f32>>> {
    let (base, key) = ep.route().ok()?;
    let url = format!("{}/embeddings", base.trim_end_matches('/'));
    let body = serde_json::json!({"model": ep.model, "input": input}).to_string();
    let req = agent_for(ureq::AgentBuilder::new(), &url)
        .build()
        .post(&url)
        .set("Content-Type", "application/json");
    let r = authorize(req.timeout(Duration::from_secs(3)), &key)
        .send_string(&body)
        .ok()?;
    let v: Value = serde_json::from_str(&r.into_string().ok()?).ok()?;
    let mut rows: Vec<_> = v["data"].as_array()?.iter().collect();
    rows.sort_by_key(|d| d["index"].as_u64());
    let vecs: Vec<Vec<f32>> = rows
        .iter()
        .map(|d| {
            d["embedding"]
                .as_array()?
                .iter()
                .map(|x| Some(x.as_f64()? as f32))
                .collect()
        })
        .collect::<Option<_>>()?;
    (vecs.len() == input.len()).then_some(vecs)
}

/// `n_ctx` from a llama.cpp `/props` answer.
fn parse_props(v: &Value) -> Option<u64> {
    v["default_generation_settings"]["n_ctx"]
        .as_u64()
        .or_else(|| v["n_ctx"].as_u64())
        .filter(|n| *n > 0)
        .map(|n| n.clamp(2048, 4_000_000))
}

/// `GET <base>/props` for the provider URL `http://host:port/v1`.
fn props_url(url: &str) -> String {
    let u = url.trim_end_matches('/');
    let u = u.strip_suffix("/v1").unwrap_or(u);
    format!("{u}/props")
}

/// Ask a llama.cpp server for the model's context size; any failure is `None`.
/// `?model=` makes a router answer for that model (it says 0 without it).
pub fn fetch_n_ctx(ep: &Endpoint) -> Option<u64> {
    let (base, key) = ep.route().ok()?;
    let req = get(&props_url(&base)).query("model", &ep.model);
    parse_props(&get_json(req, &key, Duration::from_millis(1500)).ok()?)
}

/// llama.cpp router mode: is the target model `unloaded`/`loading`? None when
/// the server does not say (the field is absent, or it cannot be asked).
pub fn model_loading(ep: &Endpoint) -> Option<bool> {
    let (base, key) = ep.route().ok()?;
    let v = models(&base, &key, Duration::from_secs(2)).ok()?;
    let m = v["data"]
        .as_array()?
        .iter()
        .find(|m| m["id"].as_str() == Some(ep.model.as_str()))?;
    let s = m["status"]["value"].as_str()?;
    Some(matches!(s, "unloaded" | "loading"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn props_parsing() {
        let p = |s: &str| parse_props(&serde_json::from_str(s).unwrap());
        assert_eq!(
            p(r#"{"default_generation_settings":{"n_ctx":32768,"x":1},"total_slots":1}"#),
            Some(32768)
        );
        assert_eq!(p(r#"{"n_ctx":4096}"#), Some(4096));
        assert_eq!(p(r#"{"n_ctx":0}"#), None);
        assert_eq!(p(r#"{"n_ctx":512}"#), Some(2048));
        assert_eq!(p(r#"{"n_ctx":99999999}"#), Some(4_000_000));
        assert_eq!(p("{}"), None);
        assert_eq!(props_url("http://h:8080/v1"), "http://h:8080/props");
        assert_eq!(props_url("http://h:8080/v1/"), "http://h:8080/props");
        assert_eq!(props_url("http://h:8080"), "http://h:8080/props");
    }
}
