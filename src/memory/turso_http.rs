//! Minimal Hrana v2 HTTP pipeline client for a local self-hosted Turso / libsql-server (`sqld`).
//! Every HTTP request goes through `crate::usage::send_free` so the usage-gate test stays green.

use anyhow::{anyhow, Result};
use serde_json::{json, Value};
use std::time::Duration;

/// Positional argument for a Hrana v2 SQL statement.
#[derive(Debug, Clone)]
pub enum HranaArg {
    Null,
    Int(i64),
    Float(f64),
    Text(String),
    Blob(Vec<u8>),
}

impl HranaArg {
    fn to_json(&self) -> Value {
        match self {
            HranaArg::Null => json!({ "type": "null" }),
            // Hrana v2 requires 64-bit integers encoded as decimal strings.
            HranaArg::Int(n) => json!({ "type": "integer", "value": n.to_string() }),
            HranaArg::Float(x) => json!({ "type": "float", "value": x }),
            HranaArg::Text(s) => json!({ "type": "text", "value": s }),
            HranaArg::Blob(b) => json!({ "type": "blob", "base64": base64_encode(b) }),
        }
    }
}

/// Returned cell value from a Hrana v2 execute result.
#[derive(Debug, Clone, PartialEq)]
pub enum HranaCell {
    Null,
    Int(i64),
    Float(f64),
    Text(String),
}

impl HranaCell {
    fn from_json(v: &Value) -> Self {
        match v.get("type").and_then(Value::as_str) {
            Some("integer") => {
                let n = v
                    .get("value")
                    .and_then(|val| val.as_i64().or_else(|| val.as_str().and_then(|s| s.parse::<i64>().ok())))
                    .unwrap_or(0);
                HranaCell::Int(n)
            }
            Some("float") => {
                let x = v
                    .get("value")
                    .and_then(|val| val.as_f64().or_else(|| val.as_str().and_then(|s| s.parse::<f64>().ok())))
                    .unwrap_or(0.0);
                HranaCell::Float(x)
            }
            Some("text") => HranaCell::Text(v.get("value").and_then(Value::as_str).unwrap_or_default().to_string()),
            _ => HranaCell::Null,
        }
    }

    pub fn as_i64(&self) -> i64 {
        match self {
            HranaCell::Int(n) => *n,
            HranaCell::Float(x) => *x as i64,
            HranaCell::Text(s) => s.parse::<i64>().unwrap_or(0),
            HranaCell::Null => 0,
        }
    }

    pub fn as_f64(&self) -> f64 {
        match self {
            HranaCell::Float(x) => *x,
            HranaCell::Int(n) => *n as f64,
            HranaCell::Text(s) => s.parse::<f64>().unwrap_or(0.0),
            HranaCell::Null => 0.0,
        }
    }

    pub fn as_str(&self) -> &str {
        match self {
            HranaCell::Text(s) => s.as_str(),
            _ => "",
        }
    }
}

/// Result of one statement in a Hrana v2 pipeline.
#[derive(Debug, Clone)]
pub struct StmtResult {
    pub rows: Vec<Vec<HranaCell>>,
    pub affected_row_count: u64,
}

/// HTTP client talking `POST /v2/pipeline` on a local `sqld` / libsql-server instance.
pub struct TursoHttpClient {
    base_url: String,
    auth_token: Option<String>,
    http: reqwest::Client,
}

impl TursoHttpClient {
    pub fn new(base_url: &str, auth_token: Option<String>) -> Result<Self> {
        let base_url = base_url.trim().trim_end_matches('/').to_string();
        if base_url.is_empty() {
            return Err(anyhow!("turso server url is empty"));
        }
        let http = reqwest::Client::builder()
            .tcp_nodelay(true)
            .timeout(Duration::from_millis(1500))
            .build()?;
        Ok(Self {
            base_url,
            auth_token: auth_token.map(|t| t.trim().to_string()).filter(|t| !t.is_empty()),
            http,
        })
    }

    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    pub async fn health(&self) -> bool {
        let url = format!("{}/health", self.base_url);
        let mut req = self.http.get(&url);
        if let Some(tok) = &self.auth_token {
            req = req.bearer_auth(tok);
        }
        matches!(crate::usage::send_free(req).await, Ok(r) if r.status().is_success())
    }

    /// Execute a batch of SQL statements with positional `?` arguments in one HTTP pipeline call.
    pub async fn pipeline_full(&self, stmts: Vec<(String, Vec<HranaArg>)>) -> Result<Vec<StmtResult>> {
        if stmts.is_empty() {
            return Ok(vec![]);
        }
        let mut requests: Vec<Value> = stmts
            .into_iter()
            .map(|(sql, args)| {
                let args_json: Vec<Value> = args.iter().map(HranaArg::to_json).collect();
                json!({
                    "type": "execute",
                    "stmt": {
                        "sql": sql,
                        "args": args_json,
                    }
                })
            })
            .collect();
        requests.push(json!({ "type": "close" }));

        let url = format!("{}/v2/pipeline", self.base_url);
        let mut req = self.http.post(&url).json(&json!({ "requests": requests }));
        if let Some(tok) = &self.auth_token {
            req = req.bearer_auth(tok);
        }
        let resp = crate::usage::send_free(req).await?;
        let status = resp.status();
        let body: Value = resp.json().await.map_err(|e| anyhow!("turso http invalid json ({status}): {e}"))?;
        if !status.is_success() {
            return Err(anyhow!("turso http status {status}: {body}"));
        }
        let results = body
            .get("results")
            .and_then(Value::as_array)
            .ok_or_else(|| anyhow!("turso http missing results array"))?;

        let mut out = Vec::with_capacity(results.len());
        for item in results {
            match item.get("type").and_then(Value::as_str) {
                Some("error") => {
                    let msg = item
                        .get("error")
                        .and_then(|e| e.get("message"))
                        .and_then(Value::as_str)
                        .unwrap_or("unknown error");
                    return Err(anyhow!("turso server error: {msg}"));
                }
                Some("ok") => {
                    let resp_obj = item.get("response").and_then(Value::as_object);
                    if resp_obj.and_then(|o| o.get("type")).and_then(Value::as_str) == Some("close") {
                        continue;
                    }
                    let res = resp_obj
                        .and_then(|o| o.get("result"))
                        .ok_or_else(|| anyhow!("turso http missing execute result"))?;
                    let affected = res
                        .get("affected_row_count")
                        .and_then(|v| v.as_u64().or_else(|| v.as_str().and_then(|s| s.parse::<u64>().ok())))
                        .unwrap_or(0);
                    let mut rows = Vec::new();
                    if let Some(arr) = res.get("rows").and_then(Value::as_array) {
                        for row_val in arr {
                            if let Some(cells) = row_val.as_array() {
                                rows.push(cells.iter().map(HranaCell::from_json).collect());
                            }
                        }
                    }
                    out.push(StmtResult {
                        rows,
                        affected_row_count: affected,
                    });
                }
                other => return Err(anyhow!("turso http unexpected result type: {other:?}")),
            }
        }
        Ok(out)
    }

    pub async fn pipeline(&self, stmts: Vec<(String, Vec<HranaArg>)>) -> Result<Vec<Vec<Vec<HranaCell>>>> {
        Ok(self.pipeline_full(stmts).await?.into_iter().map(|r| r.rows).collect())
    }

    pub async fn execute(&self, sql: &str, args: Vec<HranaArg>) -> Result<u64> {
        let mut res = self.pipeline_full(vec![(sql.to_string(), args)]).await?;
        Ok(res.pop().map_or(0, |r| r.affected_row_count))
    }

    pub async fn query(&self, sql: &str, args: Vec<HranaArg>) -> Result<Vec<Vec<HranaCell>>> {
        let mut res = self.pipeline(vec![(sql.to_string(), args)]).await?;
        Ok(res.pop().unwrap_or_default())
    }
}

/// Compact standard RFC 4648 base64 encoder so `TursoHttpClient` needs no extra crate.
fn base64_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = if chunk.len() > 1 { chunk[1] as u32 } else { 0 };
        let b2 = if chunk.len() > 2 { chunk[2] as u32 } else { 0 };
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((n >> 18) & 63) as usize] as char);
        out.push(TABLE[((n >> 12) & 63) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((n >> 6) & 63) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(n & 63) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hrana_arg_encodes_integer_as_string() {
        assert_eq!(HranaArg::Int(42).to_json(), json!({ "type": "integer", "value": "42" }));
        assert_eq!(HranaArg::Null.to_json(), json!({ "type": "null" }));
        assert_eq!(HranaArg::Float(1.5).to_json(), json!({ "type": "float", "value": 1.5 }));
        assert_eq!(HranaArg::Text("hi".into()).to_json(), json!({ "type": "text", "value": "hi" }));
        assert_eq!(HranaArg::Blob(b"foo".to_vec()).to_json(), json!({ "type": "blob", "base64": "Zm9v" }));
    }

    #[test]
    fn hrana_cell_parses_string_and_number_values() {
        assert_eq!(HranaCell::from_json(&json!({ "type": "integer", "value": "99" })).as_i64(), 99);
        assert_eq!(HranaCell::from_json(&json!({ "type": "integer", "value": 77 })).as_i64(), 77);
        assert_eq!(HranaCell::from_json(&json!({ "type": "float", "value": "0.25" })).as_f64(), 0.25);
        assert_eq!(HranaCell::from_json(&json!({ "type": "float", "value": 0.5 })).as_f64(), 0.5);
        assert_eq!(HranaCell::from_json(&json!({ "type": "text", "value": "nova" })).as_str(), "nova");
    }

    #[test]
    fn base64_matches_rfc4648_vectors() {
        assert_eq!(base64_encode(b""), "");
        assert_eq!(base64_encode(b"f"), "Zg==");
        assert_eq!(base64_encode(b"fo"), "Zm8=");
        assert_eq!(base64_encode(b"foo"), "Zm9v");
        assert_eq!(base64_encode(b"foobar"), "Zm9vYmFy");
    }
}
