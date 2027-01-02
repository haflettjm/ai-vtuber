//! Nova, an AI VTuber in one program. The parts talk over the event bus in [`events`].
//!
//! - Hearing: [`audio`], [`vad`], [`smart_turn`], [`asr`], [`reactions`], [`speaker_id`], put
//!   together by [`session`].
//! - Thinking: [`brain`], with [`operator`] and [`addressing`] for whose turn it is, [`persona`],
//!   [`llm`] and [`memory`].
//! - Speaking and moving: [`script`], [`safety`], [`voice`], [`face_policy`], [`avatar`], [`stage`]
//!   and [`moves`].
//! - Calls: [`mumble_control`], [`mumble`], [`discord`], [`mute`], [`video`] and [`rejoin`].
//! - Watching over it: [`ui`], [`audit`], [`usage`], [`eventlog`] and [`evolve`].
//!
//! The program itself is `src/bin/listen.rs`. See docs/ARCHITECTURE.md for the details.

pub mod addressing;
pub mod age;
pub mod asr;
pub mod audit;
pub mod avatar;
pub mod awareness;
pub mod battle;
pub mod brain;
pub mod audio;
pub mod computer;
pub mod discord;
pub mod config;
pub mod eventlog;
pub mod events;
pub mod evolve;
pub mod harness;
pub mod session;
pub mod state;
pub mod ui;
pub mod vad;
pub mod stage;
pub mod story;
pub mod talk;
pub mod voice;
pub mod turn_timing;
pub mod wardrobe;
pub mod warm;
pub mod voice_sample;
pub mod embed;
pub mod emotes;
pub mod face_policy;
pub mod llm;
pub mod lorebook;
pub mod memory;
pub mod moves;
pub mod call_voices;
pub mod callers;
pub mod mumble;
pub mod mumble_control;
pub mod mute;
pub mod rejoin;
pub mod perf;
pub mod telemetry;
pub mod usage;
pub mod thoughts;
pub mod video;
pub mod operator;
pub mod persona;
pub mod pi_harness;
pub mod reactions;
pub mod safety;
pub mod script;
pub mod situation;
pub mod smart_turn;
pub mod social;
pub mod speaker_id;
