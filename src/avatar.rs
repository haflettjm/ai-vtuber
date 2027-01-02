//! VR and avatar control: hand-written OSC 1.0 over UDP, dry-run backend,
//! bus state events, safety gating, and emergency stop.
//! This is the only place where commands for her body leave the program.

mod vrchat;
pub use vrchat::{decode_osc, VrchatWorldState};

use crate::computer::KillSwitch;
use crate::events::{Bus, Event, AVATAR_STATE, SPEECH_VISEME};
use crate::harness::CancelToken;
use crate::voice::Viseme;
use crate::script::EMOTIONS;
use anyhow::{bail, Result};
use futures::future::BoxFuture;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::net::UdpSocket;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const DEFAULT_MOVE_MAX_MS: u64 = 1500;
const MAX_TIMED_MOVE_MS: u64 = 2500;

/// Strength of her movements on the stage page, as multipliers: 1.0 is normal. Set under `[avatar]`
/// in the config and changed live from the console.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct AvatarTuning {
    /// How firmly the body follows its target pose. Kept within 0.35 and 2.5.
    pub spring_stiffness: f32,
    /// Movement while she talks. Kept within 0 and 2.2.
    pub talk_amplitude: f32,
    /// Size of gestures. Kept within 0.2 and 2.
    pub gesture_amplitude: f32,
    /// Sway while nothing happens. Kept within 0 and 2.
    pub idle_sway: f32,
}

impl Default for AvatarTuning {
    fn default() -> Self {
        Self {
            spring_stiffness: 1.0,
            talk_amplitude: 1.0,
            gesture_amplitude: 1.0,
            idle_sway: 1.0,
        }
    }
}

impl AvatarTuning {
    /// The same values, each moved into its allowed range.
    pub fn clamped(self) -> Self {
        Self {
            spring_stiffness: self.spring_stiffness.clamp(0.35, 2.5),
            talk_amplitude: self.talk_amplitude.clamp(0.0, 2.2),
            gesture_amplitude: self.gesture_amplitude.clamp(0.2, 2.0),
            idle_sway: self.idle_sway.clamp(0.0, 2.0),
        }
    }
}

/// The `[avatar]` section of config.toml.
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AvatarConfig {
    /// Off: every command is refused and nothing is sent.
    pub enabled: bool,
    /// "dry-run" only records commands; "osc" sends them over UDP.
    pub backend: String,
    /// Host and port that get the OSC messages. 9000 is the port VRChat listens on.
    pub osc_addr: String,
    /// Optional local UDP address to receive VRChat OSC messages (for example "127.0.0.1:9001").
    #[serde(default)]
    pub osc_listen_addr: String,
    /// The model the stage page shows, in VRM format.
    pub vrm_path: String,
    /// Folder with the animation clips for the stage page.
    pub animations_dir: String,
    /// What moves her face: "neurosync", "heuristic", or "auto" for the first that loads.
    pub face_policy: String,
    /// Folder with the two NeuroSync ONNX files.
    pub neurosync_dir: String,
    /// See [`AvatarTuning::spring_stiffness`].
    pub spring_stiffness: f32,
    /// See [`AvatarTuning::talk_amplitude`].
    pub talk_amplitude: f32,
    /// See [`AvatarTuning::gesture_amplitude`].
    pub gesture_amplitude: f32,
    /// See [`AvatarTuning::idle_sway`].
    pub idle_sway: f32,
}

impl Default for AvatarConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            backend: "dry-run".into(),
            osc_addr: "127.0.0.1:9000".into(),
            osc_listen_addr: String::new(),
            vrm_path: "assets/avatars/default.vrm".into(),
            animations_dir: "assets/animations".into(),
            face_policy: "auto".into(),
            neurosync_dir: "models/neurosync".into(),
            spring_stiffness: 1.0,
            talk_amplitude: 1.0,
            gesture_amplitude: 1.0,
            idle_sway: 1.0,
        }
    }
}

impl AvatarConfig {
    /// The four movement settings, moved into their allowed ranges.
    pub fn tuning(&self) -> AvatarTuning {
        AvatarTuning {
            spring_stiffness: self.spring_stiffness,
            talk_amplitude: self.talk_amplitude,
            gesture_amplitude: self.gesture_amplitude,
            idle_sway: self.idle_sway,
        }
        .clamped()
    }
}

/// What the stage page measured about her movement over about one second. The page posts it to the
/// console server, which adds the warnings from [`diagnose`](Self::diagnose) and publishes it.
/// Spans are the degrees a part moved between its two extremes in that time.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct AvatarTelemetrySample {
    /// Unix seconds. Filled in by the server.
    pub wall: f64,
    pub fps: f32,
    /// Average time between two frames.
    pub dt_avg_ms: f32,
    /// Longest time between two frames.
    pub dt_max_ms: f32,
    /// Frames that took longer than 45 ms.
    pub hitches: u32,
    /// How the face is driven: "arkit52", "vroid-fcl" or "preset", from most to least detail.
    pub rig_tier: String,
    /// "listening", "thinking", "speaking" or "idle".
    pub phase: String,
    pub emotion: String,
    pub active_gestures: Vec<String>,
    /// The animation clip with the most weight; empty when none plays.
    pub active_vrma: String,
    /// Weight of that clip, 0 to 1.
    pub vrma_weight: f32,
    pub head_span_deg: f32,
    pub torso_span_deg: f32,
    /// The arm that moved more.
    pub arms_span_deg: f32,
    pub fingers_span_deg: f32,
    pub hips_legs_span_deg: f32,
    /// Distance between the extremes of the hip position.
    pub hips_shift_cm: f32,
    /// Largest turn of one bone between two frames.
    pub max_step_deg: f32,
    /// Fastest turn of one bone, in degrees per second.
    pub peak_vel_deg_s: f32,
    /// Jumps of more than 4.5 degrees in a frame that was not late. They look like glitches.
    pub snap_count: u32,
    /// The bone behind `max_step_deg`.
    pub worst_bone: String,
    /// Closest a hand or forearm came to the mouth; 0 when it was not measured.
    pub min_hand_mouth_cm: f32,
    /// Frames with an arm in front of her face.
    pub face_occluded_frames: u32,
    pub jaw_open_max: f32,
    /// Mouth poses that were shown.
    pub visemes_ok: u32,
    /// Mouth poses that came too late to show.
    pub visemes_dropped_stale: u32,
    /// Mouth poses that came while the page did not think she was speaking.
    pub visemes_dropped_not_speaking: u32,
    /// Active 3D scene id reported by the stage.
    pub scene: String,
    /// Active camera shot name reported by the stage.
    pub camera_shot: String,
    /// Active camera movement name reported by the stage.
    pub camera_movement: String,
    /// Current body facing yaw offset in degrees.
    pub facing_deg: f32,
    /// Concise live description of how the avatar is standing and where her hands are.
    #[serde(default)]
    pub posture_summary: String,
    /// Structured body proprioception metrics sampled from the live 3D skeleton.
    #[serde(default)]
    pub posture: serde_json::Value,
    /// Stage window kind: "desktop", "studio", or "theater".
    #[serde(default)]
    pub stage_kind: String,
    /// Active motionPipeline writer: "idle", "clip", "emage", or "vrma".
    #[serde(default)]
    pub motion_writer: String,
    /// Current EMAGE FootIK blend weight (0..1).
    #[serde(default)]
    pub foot_ik_weight: f32,
    /// Current bodyTurn locomotion lower-body blend weight (0..1).
    #[serde(default)]
    pub locomotion_weight: f32,
    /// Max knee flexion angle in degrees during this window.
    #[serde(default)]
    pub knee_bend_deg: f32,
    /// Hips rotation span in degrees during this window.
    #[serde(default)]
    pub pelvis_tilt_deg: f32,
    /// Max horizontal drift of the grounded planted foot in cm.
    #[serde(default)]
    pub foot_slide_cm: f32,
    /// Queued combo steps plus delayed reply emote timers.
    #[serde(default)]
    pub move_queue_depth: u32,
    /// Number of bound ARKit-52 face morph channels.
    #[serde(default)]
    pub face_rig_bindings: u32,
    /// Count of ARKit-52 channels that exceeded 0.05 in this window.
    #[serde(default)]
    pub face_active_channels: u32,
    /// Peak mouthSmileLeft/Right weight observed.
    #[serde(default)]
    pub smile_max: f32,
    /// Peak brow excursion observed across brow ARKit channels.
    #[serde(default)]
    pub brow_span: f32,
    /// Number of blinks completed in this window.
    #[serde(default)]
    pub blink_count: u32,
    /// Peak non-mouth NeuroSync prosody weight observed.
    #[serde(default)]
    pub neuro_prosody_max: f32,
    /// Peak FaceLayer override weight during a move clip.
    #[serde(default)]
    pub face_move_override: f32,
}

impl AvatarTelemetrySample {
    /// Plain warnings about what looks wrong, empty when all is well. Low movement only counts
    /// while she speaks and at least 15 mouth poses were shown.
    pub fn diagnose(&self) -> Vec<String> {
        let mut warnings = Vec::new();
        if self.snap_count > 0 {
            warnings.push(format!(
                "pose_snap: {} snaps (max {:.1} deg on {})",
                self.snap_count, self.max_step_deg, self.worst_bone
            ));
        }
        if self.face_occluded_frames > 0 {
            warnings.push(format!(
                "face_occluded: {} frames (min hand-mouth {:.1} cm)",
                self.face_occluded_frames, self.min_hand_mouth_cm
            ));
        }
        if self.phase == "speaking" && self.visemes_ok >= 15 && self.torso_span_deg < 2.0 {
            warnings.push(format!("minimal_torso_motion: {:.1} deg while speaking", self.torso_span_deg));
        }
        if self.phase == "speaking"
            && self.visemes_ok >= 15
            && self.arms_span_deg < 6.0
            && self.vrma_weight < 0.1
        {
            warnings.push(format!("minimal_arm_motion: {:.1} deg while speaking", self.arms_span_deg));
        }
        if self.phase == "speaking"
            && self.face_rig_bindings >= 24
            && self.visemes_ok >= 15
            && self.face_active_channels < 4
        {
            warnings.push(format!("dead_face_while_speaking: only {} active channels", self.face_active_channels));
        }
        if self.foot_slide_cm > 6.0 {
            warnings.push(format!("excessive_foot_slide: {:.1} cm", self.foot_slide_cm));
        }
        if self.motion_writer == "clip" && self.knee_bend_deg < 3.0 && self.hips_legs_span_deg > 10.0 {
            warnings.push(format!("locked_straight_knees: {:.1} deg during active clip", self.knee_bend_deg));
        }
        if self.visemes_dropped_not_speaking > 3 {
            warnings.push(format!(
                "dropped_visemes_while_muted_state: {}",
                self.visemes_dropped_not_speaking
            ));
        }
        if self.fps > 0.0 && self.fps < 24.0 {
            warnings.push(format!("low_fps: {:.1}", self.fps));
        }
        warnings
    }
}

/// One argument of an OSC message.
#[derive(Debug, Clone, PartialEq)]
pub enum OscArg {
    Int(i32),
    Float(f32),
    Str(String),
    /// Sent as a type tag only, without data.
    Bool(bool),
}

// OSC strings end with a zero byte and are padded to a multiple of four bytes.
fn push_osc_str(buf: &mut Vec<u8>, s: &str) {
    buf.extend_from_slice(s.as_bytes());
    buf.push(0);
    while buf.len() % 4 != 0 {
        buf.push(0);
    }
}

/// Encodes one OSC 1.0 message packet.
pub fn encode_osc(addr: &str, args: &[OscArg]) -> Vec<u8> {
    let mut buf = Vec::with_capacity(addr.len() + 16);
    push_osc_str(&mut buf, addr);
    let mut tags = String::with_capacity(args.len() + 1);
    tags.push(',');
    for arg in args {
        tags.push(match arg {
            OscArg::Int(_) => 'i',
            OscArg::Float(_) => 'f',
            OscArg::Str(_) => 's',
            OscArg::Bool(true) => 'T',
            OscArg::Bool(false) => 'F',
        });
    }
    push_osc_str(&mut buf, &tags);
    for arg in args {
        match arg {
            OscArg::Int(v) => buf.extend_from_slice(&v.to_be_bytes()),
            OscArg::Float(v) => buf.extend_from_slice(&v.to_be_bytes()),
            OscArg::Str(s) => push_osc_str(&mut buf, s),
            OscArg::Bool(_) => {}
        }
    }
    buf
}

/// Something the avatar can do. The brain and the thinker make these; the JSON form is tagged with
/// `op`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum AvatarCmd {
    /// One of [`EMOTIONS`]; anything else shows the first one.
    Expression { emotion: String },
    /// She starts or stops talking.
    Speaking { on: bool },
    /// Plays a gesture by name.
    Gesture { name: String },
    /// Where she looks, normally -1 to 1 on both axes. Sent as given.
    Gaze { x: f32, y: f32 },
    /// Sets an avatar parameter. A name that starts with `/` is used as the whole OSC address.
    ParamFloat { name: String, value: f32 },
    /// The same for a whole number.
    ParamInt { name: String, value: i32 },
    /// The same for a switch.
    ParamBool { name: String, value: bool },
    /// Shows text in the chat box of the VR app, at once and without opening the keyboard.
    Chatbox { text: String },
    /// Walks and turns, each -1 to 1. It goes on until [`StopMove`](Self::StopMove) or watchdog expiry.
    Move { forward: f32, strafe: f32, turn: f32 },
    /// Walks and turns for `duration_ms` (clamped to 1..=2500 ms), then automatically stops.
    TimedMove { forward: f32, strafe: f32, turn: f32, duration_ms: u64 },
    /// Presses and releases jump (`/input/Jump`).
    Jump,
    /// Presses and releases right-hand interact (`/input/UseRight`).
    Interact,
    /// Presses and releases snap turn left or right (`/input/ComfortLeft` or `/input/ComfortRight`).
    SnapTurn { left: bool },
    /// Stops walking and turning.
    StopMove,
    /// Moves a body tracker; see [`valid_tracker_slot`] for the slots.
    TrackerPose { slot: String, pos: [f32; 3], rot: [f32; 3] },
}

/// Maps `script::EMOTIONS` labels to VRChat Expression integer indices.
/// Returns 0 for a label it does not know.
pub fn expression_index(emotion: &str) -> i32 {
    let key = emotion.trim().to_lowercase();
    EMOTIONS.iter().position(|&e| e == key).unwrap_or(0) as i32
}

/// Slots are "head" and "1" to "8".
pub fn valid_tracker_slot(slot: &str) -> bool {
    slot == "head" || matches!(slot, "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8")
}

fn param_addr(name: &str) -> String {
    if name.starts_with('/') {
        name.to_string()
    } else {
        format!("/avatar/parameters/{name}")
    }
}

impl AvatarCmd {
    /// Short name for logs and events.
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Expression { .. } => "expression",
            Self::Speaking { .. } => "speaking",
            Self::Gesture { .. } => "gesture",
            Self::Gaze { .. } => "gaze",
            Self::ParamFloat { .. } => "param_float",
            Self::ParamInt { .. } => "param_int",
            Self::ParamBool { .. } => "param_bool",
            Self::Chatbox { .. } => "chatbox",
            Self::Move { .. } => "move",
            Self::TimedMove { .. } => "timed_move",
            Self::Jump => "jump",
            Self::Interact => "interact",
            Self::SnapTurn { .. } => "snap_turn",
            Self::StopMove => "stop_move",
            Self::TrackerPose { .. } => "tracker_pose",
        }
    }

    /// Whether only trusted input may cause this. Untrusted people can change her face, gestures
    /// and gaze, but cannot move her, write in the chat box or set parameters.
    pub fn requires_trust(&self) -> bool {
        matches!(
            self,
            Self::Move { .. }
                | Self::TimedMove { .. }
                | Self::Jump
                | Self::Interact
                | Self::SnapTurn { .. }
                | Self::Chatbox { .. }
                | Self::ParamFloat { .. }
                | Self::ParamInt { .. }
                | Self::ParamBool { .. }
                | Self::TrackerPose { .. }
        )
    }

    /// The OSC messages as address and arguments. Movement is limited to -1 to 1. Fails only for a
    /// tracker slot that does not exist.
    pub fn to_osc_messages(&self) -> Result<Vec<(String, Vec<OscArg>)>> {
        Ok(match self {
            Self::Expression { emotion } => {
                vec![("/avatar/parameters/Expression".into(), vec![OscArg::Int(expression_index(emotion))])]
            }
            Self::Speaking { on } => {
                vec![("/avatar/parameters/Speaking".into(), vec![OscArg::Bool(*on)])]
            }
            Self::Gesture { name } => {
                vec![("/avatar/parameters/Gesture".into(), vec![OscArg::Str(name.clone())])]
            }
            Self::Gaze { x, y } => vec![
                ("/avatar/parameters/GazeX".into(), vec![OscArg::Float(*x)]),
                ("/avatar/parameters/GazeY".into(), vec![OscArg::Float(*y)]),
            ],
            Self::ParamFloat { name, value } => vec![(param_addr(name), vec![OscArg::Float(*value)])],
            Self::ParamInt { name, value } => vec![(param_addr(name), vec![OscArg::Int(*value)])],
            Self::ParamBool { name, value } => vec![(param_addr(name), vec![OscArg::Bool(*value)])],
            Self::Chatbox { text } => vec![("/chatbox/input".into(), vec![OscArg::Str(text.clone()), OscArg::Bool(true)])],
            Self::Move { forward, strafe, turn }
            | Self::TimedMove { forward, strafe, turn, .. } => vec![
                ("/input/MoveForward".into(), vec![OscArg::Float(forward.clamp(-1.0, 1.0))]),
                ("/input/MoveHorizontal".into(), vec![OscArg::Float(strafe.clamp(-1.0, 1.0))]),
                ("/input/LookHorizontal".into(), vec![OscArg::Float(turn.clamp(-1.0, 1.0))]),
            ],
            Self::Jump => vec![
                ("/input/Jump".into(), vec![OscArg::Int(1)]),
                ("/input/Jump".into(), vec![OscArg::Int(0)]),
            ],
            Self::Interact => vec![
                ("/input/UseRight".into(), vec![OscArg::Int(1)]),
                ("/input/UseRight".into(), vec![OscArg::Int(0)]),
            ],
            Self::SnapTurn { left } => {
                let addr = if *left { "/input/ComfortLeft" } else { "/input/ComfortRight" };
                vec![
                    (addr.into(), vec![OscArg::Int(1)]),
                    (addr.into(), vec![OscArg::Int(0)]),
                ]
            }
            Self::StopMove => vec![
                ("/input/MoveForward".into(), vec![OscArg::Float(0.0)]),
                ("/input/MoveHorizontal".into(), vec![OscArg::Float(0.0)]),
                ("/input/LookHorizontal".into(), vec![OscArg::Float(0.0)]),
            ],
            Self::TrackerPose { slot, pos, rot } => {
                if !valid_tracker_slot(slot) {
                    bail!("invalid tracker slot: {slot}");
                }
                vec![
                    (format!("/tracking/trackers/{slot}/position"), pos.iter().copied().map(OscArg::Float).collect()),
                    (format!("/tracking/trackers/{slot}/rotation"), rot.iter().copied().map(OscArg::Float).collect()),
                ]
            }
        })
    }

    /// The same messages, encoded and ready to send.
    pub fn to_osc_packets(&self) -> Result<Vec<Vec<u8>>> {
        Ok(self.to_osc_messages()?.into_iter().map(|(a, args)| encode_osc(&a, &args)).collect())
    }
}

/// Where avatar commands go.
pub trait AvatarBackend: Send + Sync {
    // Recording every audio sample in the dry-run command history grows without bound.
    /// Whether mouth movement is sent as well, about 50 times a second.
    fn streams_mouth(&self) -> bool { false }
    /// Carries out one command and returns a short description for the log. It does not check
    /// permissions: [`AvatarRig::apply`] does.
    fn send(&self, cmd: &AvatarCmd) -> BoxFuture<'_, Result<String>>;
}

/// Sends nothing and remembers every command. The default backend, also used in tests.
#[derive(Default)]
pub struct DryRunAvatar {
    commands: Mutex<Vec<AvatarCmd>>,
    packets: Mutex<Vec<Vec<u8>>>,
}

impl DryRunAvatar {
    /// Starts with an empty record.
    pub fn new() -> Self {
        Self::default()
    }

    /// Every command so far, oldest first.
    pub fn recorded_commands(&self) -> Vec<AvatarCmd> {
        self.commands.lock().unwrap().clone()
    }

    /// Every packet that would have been sent, oldest first.
    pub fn recorded_packets(&self) -> Vec<Vec<u8>> {
        self.packets.lock().unwrap().clone()
    }
}

impl AvatarBackend for DryRunAvatar {
    fn send(&self, cmd: &AvatarCmd) -> BoxFuture<'_, Result<String>> {
        let cmd = cmd.clone();
        Box::pin(async move {
            let pkts = cmd.to_osc_packets()?;
            let count = pkts.len();
            self.commands.lock().unwrap().push(cmd.clone());
            self.packets.lock().unwrap().extend(pkts);
            Ok(format!("dry-run: {} ({count} osc)", cmd.kind()))
        })
    }
}

/// Sends commands as OSC over UDP. Nobody confirms UDP, so success only means "sent".
pub struct OscAvatar {
    socket: UdpSocket,
    addr: String,
}

impl OscAvatar {
    /// Opens a local socket. `osc_addr` is only looked up when something is sent.
    pub fn new(osc_addr: impl Into<String>) -> Result<Self> {
        let socket = UdpSocket::bind("127.0.0.1:0")?;
        Ok(Self { socket, addr: osc_addr.into() })
    }
}

impl AvatarBackend for OscAvatar {
    fn streams_mouth(&self) -> bool { true }

    fn send(&self, cmd: &AvatarCmd) -> BoxFuture<'_, Result<String>> {
        let cmd = cmd.clone();
        Box::pin(async move {
            let pkts = cmd.to_osc_packets()?;
            for pkt in &pkts {
                self.socket.send_to(pkt, &self.addr)?;
            }
            Ok(format!("osc: {} -> {} ({} packets)", cmd.kind(), self.addr, pkts.len()))
        })
    }
}

/// The backend named in the config. Fails for an unknown name or when no socket can be opened.
pub fn backend_from_config(cfg: &AvatarConfig) -> Result<Arc<dyn AvatarBackend>> {
    match cfg.backend.as_str() {
        "dry-run" => Ok(Arc::new(DryRunAvatar::new())),
        "osc" => Ok(Arc::new(OscAvatar::new(&cfg.osc_addr)?)),
        other => bail!("unknown [avatar] backend \"{other}\" (use dry-run or osc)"),
    }
}

/// What became of one command.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AvatarDecision {
    pub allowed: bool,
    /// "allowed", or why it was refused.
    pub reason: String,
    /// What the backend said; empty when it was refused.
    pub result: String,
}

/// The gate in front of the backend: checks the on switch, the kill switch and trust, and reports
/// every decision as AVATAR_STATE. Clones share one body.
#[derive(Clone)]
pub struct AvatarRig {
    backend: Arc<dyn AvatarBackend>,
    kill: KillSwitch,
    bus: Bus,
    enabled: bool,
    // The line being spoken. Mouth frames of any other line are ignored.
    speech: Arc<tokio::sync::Mutex<Option<CancelToken>>>,
    vrchat: Arc<Mutex<VrchatWorldState>>,
    // Generation counter prevents an older move timer from cancelling a newer move.
    move_gen: Arc<AtomicU64>,
}

impl AvatarRig {
    /// `kill` is shared with the computer actions, so that one switch stops both.
    pub fn new(backend: Arc<dyn AvatarBackend>, kill: KillSwitch, bus: Bus) -> Self {
        Self {
            backend,
            kill,
            bus,
            enabled: true,
            speech: Default::default(),
            vrchat: Default::default(),
            move_gen: Default::default(),
        }
    }

    /// Used to turn the avatar off from the config.
    pub fn with_enabled(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
        self
    }

    /// Starts a background UDP listener on `addr` when non-empty.
    pub fn with_osc_listener(self, addr: &str) -> Result<Self> {
        let trimmed = addr.trim();
        if !trimmed.is_empty() {
            vrchat::spawn_osc_listener(trimmed, self.vrchat.clone())?;
        }
        Ok(self)
    }

    /// Snapshot of the latest incoming VRChat OSC world state.
    pub fn vrchat_world_state(&self) -> VrchatWorldState {
        self.vrchat.lock().unwrap().clone()
    }

    /// Concise VRChat state summary for prompts, or empty if no packets have arrived.
    pub fn vrchat_prompt_summary(&self) -> String {
        self.vrchat.lock().unwrap().prompt_summary()
    }

    fn arm_move_watchdog(&self, duration_ms: u64) {
        let move_id = self.move_gen.fetch_add(1, Ordering::SeqCst) + 1;
        let rig = self.clone();
        let mut kill_rx = self.kill.trips();
        tokio::spawn(async move {
            if !rig.kill.is_tripped() {
                tokio::select! {
                    _ = tokio::time::sleep(Duration::from_millis(duration_ms)) => {}
                    _ = kill_rx.changed() => {}
                }
            }
            if rig.move_gen.load(Ordering::SeqCst) == move_id {
                let _ = rig.stop_command(AvatarCmd::StopMove, "dead_man_watchdog").await;
            }
        });
    }

    /// Sends one command if it is allowed. A refusal is an `Ok` with `allowed: false`; an error
    /// means that the backend failed.
    pub async fn apply(&self, cmd: &AvatarCmd, trusted: bool) -> Result<AvatarDecision> {
        let deny = |reason: &str| {
            let d = AvatarDecision { allowed: false, reason: reason.into(), result: String::new() };
            self.bus.publish(Event::new(
                AVATAR_STATE,
                json!({"cmd": cmd, "kind": cmd.kind(), "allowed": false, "reason": d.reason, "result": ""}),
            ));
            Ok(d)
        };
        if !self.enabled {
            return deny("avatar disabled");
        }
        if self.kill.is_tripped() {
            return deny("kill switch active");
        }
        if !trusted && cmd.requires_trust() {
            return deny("untrusted input cannot trigger privileged avatar commands");
        }
        if let AvatarCmd::TrackerPose { slot, .. } = cmd {
            if !valid_tracker_slot(slot) {
                return deny(&format!("invalid tracker slot: {slot}"));
            }
        }
        if let AvatarCmd::Gesture { name } = cmd { crate::moves::began(name); }
        let result = self.backend.send(cmd).await?;
        match cmd {
            AvatarCmd::Move { .. } => self.arm_move_watchdog(DEFAULT_MOVE_MAX_MS),
            AvatarCmd::TimedMove { duration_ms, .. } => {
                self.arm_move_watchdog((*duration_ms).clamp(1, MAX_TIMED_MOVE_MS));
            }
            AvatarCmd::StopMove => {
                self.move_gen.fetch_add(1, Ordering::SeqCst);
            }
            _ => {}
        }
        let d = AvatarDecision { allowed: true, reason: "allowed".into(), result };
        self.bus.publish(Event::new(
            AVATAR_STATE,
            json!({"cmd": cmd, "kind": cmd.kind(), "allowed": true, "reason": d.reason, "result": d.result}),
        ));
        Ok(d)
    }

    /// Call when a spoken line begins. `token` names the line until
    /// [`end_speech`](Self::end_speech).
    pub(crate) async fn start_speech(&self, token: &CancelToken) {
        let mut active = self.speech.lock().await;
        *active = Some(token.clone());
        if self.kill.is_tripped() { token.cancel(); }
        if !token.is_cancelled() {
            let _ = self.apply(&AvatarCmd::Speaking { on: true }, false).await;
        }
    }

    /// Shows one mouth pose. Ignored when `token` is not the current line or was cancelled.
    pub(crate) async fn speech_frame(&self, token: &CancelToken, frame: Viseme) {
        let active = self.speech.lock().await;
        if !active.as_ref().is_some_and(|t| t.ptr_eq(token)) { return; }
        if self.kill.is_tripped() { token.cancel(); }
        if token.is_cancelled() { return; }
        let _ = self.mouth(frame).await;
    }

    // Only internally generated PCM levels can take this fixed-address path.
    // Arbitrary ParamFloat commands still require trust in apply().
    async fn mouth(&self, frame: Viseme) -> Result<()> {
        self.bus.publish(Event::new(SPEECH_VISEME, json!(frame)));
        if !self.enabled || !self.backend.streams_mouth() { return Ok(()); }
        let voice = self.backend.send(&AvatarCmd::ParamFloat { name: "Voice".into(), value: frame.rms }).await;
        let jaw = self.backend.send(&AvatarCmd::ParamFloat { name: "MouthOpen".into(), value: frame.weight }).await;
        voice.and(jaw).map(|_| ())
    }

    // Skips the kill switch on purpose: stopping must always work.
    async fn stop_command(&self, cmd: AvatarCmd, reason: &str) -> Result<()> {
        if !self.enabled { return Ok(()); }
        let result = self.backend.send(&cmd).await?;
        self.bus.publish(Event::new(
            AVATAR_STATE,
            json!({"cmd": cmd, "kind": cmd.kind(), "allowed": true, "reason": reason, "result": result}),
        ));
        Ok(())
    }

    // Closes the mouth even when the speaking command fails.
    async fn silence(&self, reason: &str) -> Result<()> {
        let mouth = self.mouth(Viseme::NEUTRAL).await;
        let speaking = self.stop_command(AvatarCmd::Speaking { on: false }, reason).await;
        mouth.and(speaking)
    }

    /// Closes the mouth, unless a newer line has already begun.
    pub(crate) async fn end_speech(&self, token: &CancelToken) {
        let mut active = self.speech.lock().await;
        if active.as_ref().is_some_and(|t| t.ptr_eq(token)) {
            *active = None;
            let _ = self.silence("speech_end").await;
        }
    }

    /// Cancels the current line, closes the mouth and stops walking. It works with the kill switch
    /// on. The speech lock is held throughout, so no old pose can follow the stop.
    pub async fn emergency_stop(&self) -> Result<()> {
        self.stop(false).await
    }

    /// A spawned barge-in reset must not interrupt a newer, uncancelled turn.
    /// Stops only when the current line is already cancelled.
    pub(crate) async fn stop_cancelled(&self) -> Result<()> {
        self.stop(true).await
    }

    async fn stop(&self, cancelled_only: bool) -> Result<()> {
        let mut active = self.speech.lock().await;
        if cancelled_only && active.as_ref().is_some_and(|token| !token.is_cancelled()) {
            return Ok(());
        }
        if let Some(token) = active.take() { token.cancel(); }
        self.move_gen.fetch_add(1, Ordering::SeqCst);
        let speech = self.silence("emergency_stop").await;
        let movement = self.stop_command(
            AvatarCmd::Move { forward: 0.0, strafe: 0.0, turn: 0.0 }, "emergency_stop",
        ).await;
        speech.and(movement)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn osc_string_alignment_for_lengths_0_to_4() {
        for s in ["", "a", "/a", "/ab", "/abc"] {
            let pkt = encode_osc(s, &[]);
            // Address portion ends before ','
            let comma = pkt.iter().position(|&b| b == b',').unwrap();
            assert_eq!(comma % 4, 0, "addr len not multiple of 4 for {:?}", s);
            assert_eq!(pkt[comma - 1], 0, "addr not NUL terminated for {:?}", s);
            assert_eq!(pkt.len() % 4, 0);
        }
    }

    #[test]
    fn osc_exact_byte_encoding() {
        let pkt = encode_osc("/a", &[OscArg::Int(1)]);
        assert_eq!(pkt, b"/a\0\0,i\0\0\0\0\0\x01");
    }

    #[tokio::test]
    async fn osc_avatar_delivers_over_loopback_udp() {
        let rx = UdpSocket::bind("127.0.0.1:0").unwrap();
        rx.set_read_timeout(Some(std::time::Duration::from_secs(2))).unwrap();
        let addr = rx.local_addr().unwrap().to_string();

        let osc = OscAvatar::new(&addr).unwrap();
        osc.send(&AvatarCmd::Expression { emotion: "happy".into() }).await.unwrap();

        let mut buf = [0u8; 256];
        let (n, _) = rx.recv_from(&mut buf).unwrap();
        assert_eq!(&buf[..n], encode_osc("/avatar/parameters/Expression", &[OscArg::Int(1)]).as_slice());
    }

    #[tokio::test]
    async fn speech_udp_is_fixed_scope_and_emergency_invalidates_pending_frames() {
        assert_eq!(AvatarConfig::default().vrm_path, "assets/avatars/default.vrm");
        let mut cfg = AvatarConfig { backend: "osc".into(), ..Default::default() };
        // Bind before sending, never inject test commands into a running VR client.
        let rx = if std::env::var_os("NOVA_TEST_OSC_DEFAULT_PORT").is_some() {
            UdpSocket::bind(&cfg.osc_addr).unwrap()
        } else {
            UdpSocket::bind("127.0.0.1:0").unwrap()
        };
        rx.set_read_timeout(Some(std::time::Duration::from_secs(1))).unwrap();
        cfg.osc_addr = rx.local_addr().unwrap().to_string();
        let kill = KillSwitch::new();
        let rig = AvatarRig::new(backend_from_config(&cfg).unwrap(), kill.clone(), Bus::new());
        let token = CancelToken::new();
        for name in ["Voice", "MouthOpen"] {
            let cmd = AvatarCmd::ParamFloat { name: name.into(), value: 1.0 };
            assert!(!rig.apply(&cmd, false).await.unwrap().allowed);
        }
        let expect = |name: &str, arg| {
            let mut buf = [0; 256];
            let n = rx.recv(&mut buf).unwrap();
            assert_eq!(&buf[..n], encode_osc(&param_addr(name), &[arg]));
        };
        rig.start_speech(&token).await;
        expect("Speaking", OscArg::Bool(true));
        let frame = Viseme { viseme: "aa", weight: 0.75, rms: 0.25, extras: None };
        rig.speech_frame(&token, frame.clone()).await;
        expect("Voice", OscArg::Float(0.25));
        expect("MouthOpen", OscArg::Float(0.75));
        kill.trip();
        rig.emergency_stop().await.unwrap();
        expect("Voice", OscArg::Float(0.0));
        expect("MouthOpen", OscArg::Float(0.0));
        expect("Speaking", OscArg::Bool(false));
        for address in ["/input/MoveForward", "/input/MoveHorizontal", "/input/LookHorizontal"] {
            expect(address, OscArg::Float(0.0));
        }
        kill.clear();
        rig.apply(&AvatarCmd::Chatbox { text: "hello".into() }, true).await.unwrap();
        let mut buf = [0; 256];
        let n = rx.recv(&mut buf).unwrap();
        assert_eq!(&buf[..n], encode_osc("/chatbox/input", &[OscArg::Str("hello".into()), OscArg::Bool(true)]));
        rig.speech_frame(&token, frame.clone()).await;
        assert!(token.is_cancelled());
        rx.set_nonblocking(true).unwrap();
        assert_eq!(rx.recv(&mut [0; 256]).unwrap_err().kind(), std::io::ErrorKind::WouldBlock);
    }

    #[test]
    fn expression_index_covers_all_emotions() {
        for (i, &em) in EMOTIONS.iter().enumerate() {
            assert_eq!(expression_index(em), i as i32);
        }
        assert_eq!(expression_index("unknown"), 0);
    }

    #[tokio::test]
    async fn rig_safety_and_emergency_stop() {
        let dry = Arc::new(DryRunAvatar::new());
        let kill = KillSwitch::new();
        let bus = Bus::new();
        let mut rx = bus.subscribe();
        let rig = AvatarRig::new(dry.clone(), kill.clone(), bus);

        // Expression allowed even untrusted.
        assert!(rig.apply(&AvatarCmd::Expression { emotion: "happy".into() }, false).await.unwrap().allowed);

        // Privileged commands denied when untrusted.
        for cmd in [
            AvatarCmd::Move { forward: 1.0, strafe: 0.0, turn: 0.0 },
            AvatarCmd::Chatbox { text: "hi".into() },
            AvatarCmd::ParamFloat { name: "x".into(), value: 0.5 },
            AvatarCmd::ParamBool { name: "b".into(), value: true },
            AvatarCmd::TrackerPose { slot: "head".into(), pos: [0.0; 3], rot: [0.0; 3] },
        ] {
            let d = rig.apply(&cmd, false).await.unwrap();
            assert!(!d.allowed, "expected untrusted deny for {:?}", cmd);
        }

        // Bad tracker slot rejected even when trusted.
        let bad = AvatarCmd::TrackerPose { slot: "9".into(), pos: [0.0; 3], rot: [0.0; 3] };
        assert!(!rig.apply(&bad, true).await.unwrap().allowed);
        assert!(bad.to_osc_packets().is_err());

        // Emergency stop works even when kill switch is tripped.
        kill.trip();
        assert!(!rig.apply(&AvatarCmd::Expression { emotion: "sad".into() }, true).await.unwrap().allowed);
        rig.emergency_stop().await.unwrap();

        let cmds = dry.recorded_commands();
        assert!(cmds.contains(&AvatarCmd::Move { forward: 0.0, strafe: 0.0, turn: 0.0 }));
        assert!(cmds.contains(&AvatarCmd::Speaking { on: false }));
        assert_eq!(rx.recv().await.unwrap().kind, AVATAR_STATE);
    }

    #[test]
    fn avatar_tuning_defaults_and_clamps() {
        let cfg = AvatarConfig::default();
        assert_eq!(cfg.animations_dir, "assets/animations");
        assert_eq!(cfg.tuning(), AvatarTuning::default());

        let clamped = AvatarTuning {
            spring_stiffness: 9.0,
            talk_amplitude: -1.0,
            gesture_amplitude: 0.0,
            idle_sway: 5.0,
        }
        .clamped();
        assert_eq!(
            clamped,
            AvatarTuning {
                spring_stiffness: 2.5,
                talk_amplitude: 0.0,
                gesture_amplitude: 0.2,
                idle_sway: 2.0,
            }
        );
    }

    #[test]
    fn osc_decode_round_trip_and_malformed() {
        let cases = [
            ("/avatar/parameters/Expression", vec![OscArg::Int(3)]),
            ("/avatar/parameters/VelocityX", vec![OscArg::Float(1.25)]),
            ("/avatar/change", vec![OscArg::Str("avtr_test_1".into())]),
            ("/avatar/parameters/Grounded", vec![OscArg::Bool(true)]),
            ("/avatar/parameters/Seated", vec![OscArg::Bool(false)]),
            (
                "/chatbox/input",
                vec![OscArg::Str("hi".into()), OscArg::Bool(true), OscArg::Int(-7), OscArg::Float(0.5)],
            ),
        ];
        for (addr, args) in cases {
            let pkt = encode_osc(addr, &args);
            let (got_addr, got_args) = decode_osc(&pkt).unwrap();
            assert_eq!(got_addr, addr);
            assert_eq!(got_args, args);
        }

        // Malformed packets must fail cleanly.
        assert!(decode_osc(b"").is_err());
        assert!(decode_osc(b"no_slash\0\0\0\0,\0\0\0").is_err());
        assert!(decode_osc(b"/a\0\0i\0\0\0").is_err());
        assert!(decode_osc(b"/a\0\0,z\0\0").is_err());
        assert!(decode_osc(b"/a\0\0,i\0\0\x00\x01").is_err());
        assert!(decode_osc(b"/a\0\0,f\0\0\x00\x01").is_err());
        assert!(decode_osc(b"/a\0\0,s\0\0abc").is_err());
    }

    #[test]
    fn vrchat_world_state_updates_and_summary() {
        let mut st = VrchatWorldState::default();
        assert_eq!(st.prompt_summary(), "");

        st.apply_osc("/avatar/change", &[OscArg::Str("avtr_nova".into())]);
        st.apply_osc("/avatar/parameters/Grounded", &[OscArg::Bool(true)]);
        st.apply_osc("/avatar/parameters/VelocityX", &[OscArg::Float(0.5)]);
        st.apply_osc("/avatar/parameters/VelocityY", &[OscArg::Float(-0.25)]);
        st.apply_osc("/avatar/parameters/VelocityZ", &[OscArg::Float(1.0)]);
        st.apply_osc("/avatar/parameters/AngularY", &[OscArg::Float(0.75)]);
        st.apply_osc("/avatar/parameters/Outfit", &[OscArg::Int(2)]);

        assert_eq!(st.avatar_id, "avtr_nova");
        assert_eq!(st.grounded, Some(true));
        assert_eq!(st.velocity, [0.5, -0.25, 1.0]);
        assert_eq!(st.angular_y, 0.75);
        assert_eq!(st.params.get("Outfit"), Some(&json!(2)));

        let summary = st.prompt_summary();
        assert!(summary.contains("avtr_nova"));
        assert!(summary.contains("grounded=true"));
        assert!(summary.contains("Outfit=2"));
    }

    #[tokio::test]
    async fn vrchat_listener_updates_from_udp() {
        let dry = Arc::new(DryRunAvatar::new());
        let probe = UdpSocket::bind("127.0.0.1:0").unwrap();
        let addr = probe.local_addr().unwrap().to_string();
        drop(probe);

        let rig = AvatarRig::new(dry, KillSwitch::new(), Bus::new())
            .with_osc_listener(&addr)
            .unwrap();
        let tx = UdpSocket::bind("127.0.0.1:0").unwrap();
        let pkt = encode_osc("/avatar/change", &[OscArg::Str("avtr_udp".into())]);
        tx.send_to(&pkt, &addr).unwrap();

        let mut ok = false;
        for _ in 0..40 {
            if rig.vrchat_world_state().avatar_id == "avtr_udp" {
                ok = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
        assert!(ok, "listener did not update avatar_id");
        assert!(rig.vrchat_prompt_summary().contains("avtr_udp"));
    }

    #[test]
    fn vrchat_gameplay_commands_and_trust() {
        let jump = AvatarCmd::Jump;
        assert_eq!(jump.kind(), "jump");
        assert!(jump.requires_trust());
        assert_eq!(
            jump.to_osc_messages().unwrap(),
            vec![
                ("/input/Jump".into(), vec![OscArg::Int(1)]),
                ("/input/Jump".into(), vec![OscArg::Int(0)]),
            ]
        );

        let interact = AvatarCmd::Interact;
        assert_eq!(interact.kind(), "interact");
        assert!(interact.requires_trust());
        assert_eq!(
            interact.to_osc_messages().unwrap(),
            vec![
                ("/input/UseRight".into(), vec![OscArg::Int(1)]),
                ("/input/UseRight".into(), vec![OscArg::Int(0)]),
            ]
        );

        let left = AvatarCmd::SnapTurn { left: true };
        assert_eq!(left.kind(), "snap_turn");
        assert!(left.requires_trust());
        assert_eq!(left.to_osc_messages().unwrap()[0].0, "/input/ComfortLeft");

        let right = AvatarCmd::SnapTurn { left: false };
        assert_eq!(right.to_osc_messages().unwrap()[0].0, "/input/ComfortRight");

        let timed = AvatarCmd::TimedMove { forward: 2.0, strafe: -2.0, turn: 0.5, duration_ms: 400 };
        assert_eq!(timed.kind(), "timed_move");
        assert!(timed.requires_trust());
        assert_eq!(
            timed.to_osc_messages().unwrap(),
            vec![
                ("/input/MoveForward".into(), vec![OscArg::Float(1.0)]),
                ("/input/MoveHorizontal".into(), vec![OscArg::Float(-1.0)]),
                ("/input/LookHorizontal".into(), vec![OscArg::Float(0.5)]),
            ]
        );
    }

    #[tokio::test]
    async fn dead_man_watchdog_expires_and_respects_generation() {
        let dry = Arc::new(DryRunAvatar::new());
        let rig = AvatarRig::new(dry.clone(), KillSwitch::new(), Bus::new());

        // First move expires at 60 ms, superseded by second move at 20 ms that expires at 200 ms.
        rig.apply(
            &AvatarCmd::TimedMove { forward: 1.0, strafe: 0.0, turn: 0.0, duration_ms: 60 },
            true,
        )
        .await
        .unwrap();
        tokio::time::sleep(Duration::from_millis(20)).await;
        rig.apply(
            &AvatarCmd::TimedMove { forward: 0.5, strafe: 0.0, turn: 0.0, duration_ms: 200 },
            true,
        )
        .await
        .unwrap();

        // After first timer would have fired, StopMove must NOT have been emitted yet.
        tokio::time::sleep(Duration::from_millis(80)).await;
        let mid_stops = dry.recorded_commands().iter().filter(|c| **c == AvatarCmd::StopMove).count();
        assert_eq!(mid_stops, 0, "older watchdog cancelled newer move");

        // After second timer fires, StopMove must be emitted once.
        tokio::time::sleep(Duration::from_millis(180)).await;
        let final_stops = dry.recorded_commands().iter().filter(|c| **c == AvatarCmd::StopMove).count();
        assert_eq!(final_stops, 1);
    }

    #[tokio::test]
    async fn dead_man_watchdog_fires_on_kill_switch() {
        let dry = Arc::new(DryRunAvatar::new());
        let kill = KillSwitch::new();
        let rig = AvatarRig::new(dry.clone(), kill.clone(), Bus::new());

        rig.apply(
            &AvatarCmd::TimedMove { forward: 1.0, strafe: 0.0, turn: 0.0, duration_ms: 2000 },
            true,
        )
        .await
        .unwrap();
        kill.trip();

        let mut stopped = false;
        for _ in 0..30 {
            if dry.recorded_commands().contains(&AvatarCmd::StopMove) {
                stopped = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(stopped, "kill switch did not immediately trigger StopMove");
    }
}
