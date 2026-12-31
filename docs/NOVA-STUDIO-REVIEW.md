# Nova studio review · 14 December 2026

The main complaint was that Nova looked robotic and moved mostly her arms. Increasing the hand and gesture settings made that imbalance easier to see. The recording also caught two interruptions and a slow reply.

## Evidence

The test used the live listener, the local Qwen speaker, ElevenLabs playback, the NeuroSync face policy and the Sakura Street avatar by Asunaro. The served renderer matched commit `0faa704`. The incoming `4cef2bc` changes added motion telemetry, animation blending changes, a dance clip and embodiment guidance after the recorded build. The findings below describe the recorded build.

On the recording machine, open [the local replay](../runs/studio-FQLLaG/review.html) and select **Show review notes only**. Each timestamp seeks just before the event. These files stay in the ignored `runs/` directory. They contain private audio and avatar imagery. Keep them local.

| Local file | Contents |
| --- | --- |
| `runs/studio-FQLLaG/session.webm` | 92.36 seconds of the studio window at 25 FPS with the listener's microphone track |
| `runs/studio-FQLLaG/studio.webm` | Original silent window capture |
| `runs/studio-FQLLaG/interaction.jsonl` | Studio controls, phase, frame rate and connection samples |
| `runs/studio-FQLLaG/notes.tsv` | Sixteen time-linked review notes |
| `runs/20261214-231447.jsonl` | Recognition, reply decisions, animation cues, speech and cancellation events |

Times are approximate, relative to the recording. The listener started about 0.50 seconds earlier. The microphone track does not isolate Nova’s output. Speech timings below use the app’s events. A generated reply can contain words that never played. The camera started in Half mode, so the footage cannot establish whether the feet were planted.

## What happened

| Replay | Interaction and observation |
| --- | --- |
| 00:00–00:15 | The studio reported 60 FPS in 180 of 183 samples. A guest greeting triggered a reply even though the transcript used another name. The intended addressee is uncertain. |
| 00:15–00:25 | A teasing expression and scoff arrived 4.86 seconds after the transcript. Zooming in exposed a repeated forward hand position and bent wrists. |
| 00:25–00:33 | Two greetings led to reply decisions 0.93 seconds apart. A filler played. The stretch at 00:30.84 raised both arms almost horizontally for about a second. It resembled a T-pose even though the app had requested an animation. |
| 00:39–00:45 | The host started speaking at 00:39.84 and adjusted the camera. A queued answer started at 00:43.96 during the mic turn. The final transcript arrived at 00:44.46 and cancelled playback after 0.50 seconds. |
| 00:47–00:54 | Nova asked a follow-up during a pause. The host resumed at 00:48.04. A partial transcript was marked as echo and the reply stopped at 00:48.81. The final transcript survived and joined the next phrase. |
| 00:54–01:12 | Feedback about robotic delivery was accepted at 00:53.99. Speech began at 01:00.05. A 12.3-second response used one teasing expression cue and one scoff. |
| 00:59–01:05 | The host chose Lively, then adjusted spring stiffness to 0.70×, Talk hands to 1.85× and Gestures to 1.65×. The server received all changes. Idle sway stayed at 1.20×. |
| 01:05–01:13 | The hands swept forward repeatedly while the torso and hips made smaller movements. The large rotation at 01:08.5 came from orbiting the camera. |
| 01:13–01:21 | The host called out the arm-heavy motion. Two fragments again produced separate reply decisions. A filler played before Nova pointed. |
| 01:24–01:32 | Nova promised a full-body demonstration. Victory raised one arm with a small torso tilt, then talk hands resumed around 01:26. There was no obvious large weight shift. The host stopped the recording during playback. The missing final speech-end event is expected. |

## Diagnosis

- **Motion.** In the recorded build, talk amplitude drove the hands directly. The hips followed stance and idle sway. The one-shot animation blend multiplier topped out at 1.15× and the final blend weight at 1. Increasing Gestures to 1.65× could not enlarge the authored pose by 65%.
- **Turn timing.** A reply that starts during an existing mic turn is a scheduling problem. A host resuming after Nova begins is a separate interruption case. Both need coverage.
- **Response delay.** The slow turn logged about 6.03 seconds of model generation. The streaming parser required three spoken words in its first clause. A two-word opener kept failing that check even after more clauses arrived. This prevented an early start on that pattern. The recording cannot establish the time saved by changing the parser.
- **Vision.** This was a local screen recording and event review. Nova had no live camera or screen feed. The review does not require a video upload or a change to the model provider.

## Reproduction

Use Full camera for pose and foot placement, then repeat in Half for comparison with the original. Compare Balanced with the exact settings above. Watch the elbows, wrists, shoulders and hips during ordinary speech, stretch and victory, and watch the transition back to idle. Interrupt mid-clip and check that the mouth closes and the pose settles. For turn timing, speak two short fragments less than a second apart, then resume speaking while a reply is pending.

The offline preview runs with `cargo run --locked --example avatar_preview`. Open the printed URL with `?cam=full`. It produces synthetic vowels and does not open the mic. For a live retest use the [stage guide](AVATAR.md). Inspect a new session with `python scripts/inspect-avatar-telemetry.py --log runs/<session>.jsonl`. The original recording predates these bone measurements.

## Changes after review

| Area | Change | Check |
| --- | --- | --- |
| Speech motion · vt-80i | A change of phrase shifts weight before the hand accent. One arm can rest while the other leads. Forearm rotation replaces most wrist bending. Quiet phrases leave room for the torso to lead. | Replay at the recorded high hand setting and watch both hands settle between accents. |
| Clips · vt-80i | Stretch now reaches diagonally with one arm and counterbalances through the hips. Victory starts with a dip, then rises into a torso twist and a V sign. The generator calculates knee bend and foot rotation for the lateral shift. | Inspect both poses from the front and side. The clips finish at rest. |
| Interruptions · vt-80i | A cancellation blends out the clip, preserves an ongoing listening pose and rejects late mouth frames until the next speech start. | Interrupt a stretch, then inject a loud late vowel. The studio should remain in Listening with the viseme off. |
| Scheduling · vt-rmu | The local ReplyNow path allows up to 220 ms from transcript arrival for a continuation, bounded by the configured turn gap. Pending replies wait for mic activity and transcription to resolve. Accepted speech replaces a waiting draft. Discarded noise lets it resume. | Regression tests cover fragment merging, supersession, noise discard and releasing the turn after synthesis failure. |
| Streaming · vt-rmu | A short opener can join the next complete clause once a following clause begins. The remainder uses original byte offsets so punctuation, Unicode and stage directions survive. | The parser test checks a short question, a gesture, a repeated phrase and an incomplete tag. |
| Gesture selection · vt-80i | The automatic victory cue checks for the standalone word `gg`. Words containing those letters, such as `rigged`, no longer trigger it by accident. | A word-boundary regression test covers this extra finding. It does not establish why the model chose victory in the original recording. |

The modified files are `src/brain.rs`, `src/script.rs`, `src/ui/avatar.js`, `scripts/build-vrma-emotes.py`, `assets/animations/stretch.vrma` and `assets/animations/victory.vrma`. Beads vt-4vx tracks the recording and vt-lwh tracks these notes.

## Validation

[Compare the original and revised poses locally](../runs/studio-FQLLaG/compare.html). Both strips show isolated clips on Nova’s rig. They use the same camera and sample each animation across its duration. The separate [full-stage sequence](../runs/studio-FQLLaG/final.jpg) shows ordinary speech, stretch, victory and cancellation from top to bottom.

- The full Rust suite passed 158 tests with two ignored. The command was `cargo test --locked -- --test-threads=1`. JavaScript syntax and whitespace checks passed. Regenerating both VRMA files in memory reproduced the saved bytes.
- On the local rig, isolated clips sampled at 60 Hz showed maximum foot-bone displacement from the first frame of 2.05 mm during stretch and 5.24 mm during victory. Blending and ordinary speech can move the feet differently.
- A Chromium replay of the release preview used synthetic vowels and the recorded high-amplitude settings. Across 14 telemetry windows the renderer reported zero snap detections and zero face-occlusion frames. The largest measured bone step was 4.07° and the closest estimated hand or forearm distance to the mouth was 22.3 cm. These are sampled heuristics. The replay used a controlled clock and cannot measure real-time performance.
- On interruption the studio stayed in Listening with the viseme off after a deliberately late speech frame. The local telemetry is in `runs/studio-FQLLaG/final.json`. No microphone or external speech service was used in this replay.

## What remains uncertain

Beads vt-arr tracks live verification. The local operator counted a guest greeting as directed at Nova. The transcript alone cannot verify who was being addressed. No speaker identity or guest filtering settings were changed. A fresh live conversation is needed to measure actual response latency, check the balance between pausing and interrupting, and judge how natural the movement feels with the real voice. The previous session ended mid-reply and cannot establish how the full answer would have played out.

## Follow-up session 20261214-233230

The host reported disappearing messages, hands swaying without a clear purpose, canned joke structures and too much explanation after a point landed. The [saved conversation](../runs/studio-F088jc/transcript.html) is a local, private export of the SQLite turns. The 14 final mic fragments became nine user turns. The database contains all nine and nine Nova replies, one flagged as interrupted. The raw monitor buffer held 500 events and the session generated 5,789 mouth frames. A separate session history now keeps the readable events through session end and resets at the next session start.

In the original log Nova used 16 gesture commands across six names. Scoff and point each appeared four times. The speaker prompt explicitly requested one or two gestures and the app dispatched inline gestures at line start. The speaker and planner now allow brief reactions, direct feedback and changes of pose within an idea. Inline gestures and expression changes follow playback. Speech motion uses different hand shapes, pauses, accent pulses, head tilts and torso turns. Present and dismiss are available as explicit actions.

I replayed the same first 214 seconds of logged animation events on the local rig with a seeded random generator and a controlled 60 Hz clock. See [before](../runs/studio-F088jc/before.jpg) and [after](../runs/studio-F088jc/release.jpg) at matching timestamps. The median angular spans in speaking windows changed from 34.0° to 63.4° for arms, 6.4° to 10.8° for head and 8.9° to 10.6° for torso. The 211 final telemetry windows had zero snap detections and zero inferred face occlusions. This replay checks the renderer using old cues. It cannot establish how natural the new responses feel or measure realtime throughput.

The estimate from last final mic text to first non-filler audio was 4.95 seconds median for nine replies, computed from speech start plus reported first audio latency. Beads vt-f8s tracks that delay. Guest addressing and half-camera review remain open in vt-arr. The Rust suite passed 160 tests with two diagnostic tests ignored.

A separate local Qwen text probe used the speaker instructions and always-on skills without live memory, mic or TTS. Initially it responded to hand feedback with a defensive joke. After adding a demonstration example it generated a wave, victory pose, scoff and shrug. It still added a closing remark. Cue selection and brevity vary with context. The probe cannot establish the timing or quality of a live performance.
