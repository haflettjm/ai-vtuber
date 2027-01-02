//! VRChat OSC 1.0 packet decoding, live world state tracking, and background UDP listener.

use super::OscArg;
use anyhow::{bail, Result};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::net::UdpSocket;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const MAX_TRACKED_PARAMS: usize = 256;
const MAX_SUMMARY_PARAMS: usize = 12;

fn read_osc_str(buf: &[u8], offset: usize) -> Result<(String, usize)> {
    let rel_nul = buf
        .get(offset..)
        .and_then(|s| s.iter().position(|&b| b == 0))
        .ok_or_else(|| anyhow::anyhow!("unterminated OSC string"))?;
    let nul_pos = offset + rel_nul;
    let s = std::str::from_utf8(&buf[offset..nul_pos])
        .map_err(|e| anyhow::anyhow!("invalid UTF-8 in OSC string: {e}"))?;
    let next = (nul_pos + 4) & !3;
    if next > buf.len() {
        bail!("truncated OSC string padding");
    }
    Ok((s.to_string(), next))
}

/// Decodes one OSC 1.0 message packet supporting `,i`, `,f`, `,s`, `,T`, and `,F`.
pub fn decode_osc(pkt: &[u8]) -> Result<(String, Vec<OscArg>)> {
    if pkt.is_empty() {
        bail!("empty OSC packet");
    }
    let (addr, mut off) = read_osc_str(pkt, 0)?;
    if !addr.starts_with('/') {
        bail!("invalid OSC address: {addr:?}");
    }
    let (tags, next_off) = read_osc_str(pkt, off)?;
    let Some(arg_tags) = tags.strip_prefix(',') else {
        bail!("missing OSC type tag prefix: {tags:?}");
    };
    off = next_off;
    let mut args = Vec::with_capacity(arg_tags.len());
    for tag in arg_tags.chars() {
        match tag {
            'i' => {
                let bytes: [u8; 4] = pkt
                    .get(off..off + 4)
                    .ok_or_else(|| anyhow::anyhow!("truncated OSC int"))?
                    .try_into()?;
                args.push(OscArg::Int(i32::from_be_bytes(bytes)));
                off += 4;
            }
            'f' => {
                let bytes: [u8; 4] = pkt
                    .get(off..off + 4)
                    .ok_or_else(|| anyhow::anyhow!("truncated OSC float"))?
                    .try_into()?;
                args.push(OscArg::Float(f32::from_be_bytes(bytes)));
                off += 4;
            }
            's' => {
                let (s, next) = read_osc_str(pkt, off)?;
                args.push(OscArg::Str(s));
                off = next;
            }
            'T' => args.push(OscArg::Bool(true)),
            'F' => args.push(OscArg::Bool(false)),
            other => bail!("unsupported OSC type tag: '{other}'"),
        }
    }
    Ok((addr, args))
}

fn osc_arg_to_json(arg: &OscArg) -> Value {
    match arg {
        OscArg::Int(v) => json!(v),
        OscArg::Float(v) if v.is_finite() => json!(v),
        OscArg::Float(_) => Value::Null,
        OscArg::Str(s) => json!(s),
        OscArg::Bool(b) => json!(b),
    }
}

/// Live VRChat state populated from incoming OSC messages.
#[derive(Debug, Clone, Default)]
pub struct VrchatWorldState {
    pub avatar_id: String,
    pub grounded: Option<bool>,
    pub velocity: [f32; 3],
    pub angular_y: f32,
    pub params: BTreeMap<String, Value>,
    pub last_packet_at: Option<Instant>,
}

impl VrchatWorldState {
    /// Updates state from one decoded OSC message.
    pub fn apply_osc(&mut self, addr: &str, args: &[OscArg]) {
        self.last_packet_at = Some(Instant::now());
        if addr == "/avatar/change" {
            if let Some(OscArg::Str(id)) = args.first() {
                self.avatar_id = id.clone();
            }
            return;
        }
        let Some(param) = addr.strip_prefix("/avatar/parameters/") else {
            return;
        };
        let Some(arg) = args.first() else {
            return;
        };
        match (param, arg) {
            ("Grounded", OscArg::Bool(b)) => self.grounded = Some(*b),
            ("Grounded", OscArg::Int(v)) => self.grounded = Some(*v != 0),
            ("VelocityX", OscArg::Float(v)) if v.is_finite() => self.velocity[0] = *v,
            ("VelocityY", OscArg::Float(v)) if v.is_finite() => self.velocity[1] = *v,
            ("VelocityZ", OscArg::Float(v)) if v.is_finite() => self.velocity[2] = *v,
            ("AngularY", OscArg::Float(v)) if v.is_finite() => self.angular_y = *v,
            _ => {}
        }
        if self.params.contains_key(param) || self.params.len() < MAX_TRACKED_PARAMS {
            self.params.insert(param.to_string(), osc_arg_to_json(arg));
        }
    }

    /// Concise summary for prompts, or empty string when no OSC packets have arrived.
    pub fn prompt_summary(&self) -> String {
        if self.last_packet_at.is_none() {
            return String::new();
        }
        let mut parts = Vec::new();
        if !self.avatar_id.is_empty() {
            parts.push(format!("avatar={}", self.avatar_id));
        }
        let grounded = match self.grounded {
            Some(true) => "true",
            Some(false) => "false",
            None => "unknown",
        };
        parts.push(format!("grounded={grounded}"));
        parts.push(format!(
            "vel=({:.2},{:.2},{:.2})",
            self.velocity[0], self.velocity[1], self.velocity[2]
        ));
        parts.push(format!("ang_y={:.2}", self.angular_y));
        let extras: Vec<String> = self
            .params
            .iter()
            .filter(|(k, _)| {
                !matches!(
                    k.as_str(),
                    "Grounded" | "VelocityX" | "VelocityY" | "VelocityZ" | "AngularY"
                )
            })
            .take(MAX_SUMMARY_PARAMS)
            .map(|(k, v)| format!("{k}={v}"))
            .collect();
        if !extras.is_empty() {
            parts.push(format!("params={}", extras.join(", ")));
        }
        format!("VRChat: {}", parts.join(", "))
    }
}

/// Spawns a background UDP listener that exits once all `AvatarRig` clones drop.
pub(crate) fn spawn_osc_listener(addr: &str, state: Arc<Mutex<VrchatWorldState>>) -> Result<()> {
    let socket = UdpSocket::bind(addr)?;
    socket.set_read_timeout(Some(Duration::from_millis(250)))?;
    let weak = Arc::downgrade(&state);
    std::thread::Builder::new()
        .name("vrchat-osc-rx".into())
        .spawn(move || {
            let mut buf = [0u8; 2048];
            loop {
                let Some(state) = weak.upgrade() else {
                    break;
                };
                match socket.recv_from(&mut buf) {
                    Ok((n, _)) => {
                        if let Ok((osc_addr, args)) = decode_osc(&buf[..n]) {
                            state.lock().unwrap().apply_osc(&osc_addr, &args);
                        }
                    }
                    Err(e)
                        if matches!(
                            e.kind(),
                            std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                        ) =>
                    {
                        continue;
                    }
                    Err(_) => {
                        std::thread::sleep(Duration::from_millis(25));
                    }
                }
            }
        })?;
    Ok(())
}
