# Settings

Nova reads `config.toml` from the folder she is started in. `listen --config FILE` picks another file.

- **A key you leave out gets the default below.** Without any file, every key does.
- **An unknown key or section is refused.** Nova does not start and names the key. The same goes for a value of the wrong type. `[evolve]` is the one exception: unknown keys there are ignored, and a wrong value only switches learning off.
- **Keys and passwords never go in this file.** They come from the environment. See [Secrets](#secrets-and-other-environment-variables).
- Most changes need a restart. `voice_id` does not, and the voice list reads and writes the file named `config.toml` in the working folder, also when `--config` names another one.

"Default" is the value in the code. "In the file" is the value in the `config.toml` of this repository: "same" when it is the default, "not listed" when the key is not there.

## `[audio]`

The microphone.

| Key | Default | In the file | Meaning |
|---|---|---|---|
| `device` | `""` | same | PipeWire name of the microphone. Empty means the system default. `listen --list-mics` lists the names, `--device` wins over this key. |
| `sample_rate` | `16000` | same | Not used. Nova always records at 16 kHz. |
| `frame_samples` | `512` | same | Samples in one piece of sound, 32 ms. It must be `512`, or the session stops with an error. |
| `record_session` | `true` | same | Keep the whole session as `runs/<session>/session.wav`. |

## `[vad]`

When speech begins and ends.

| Key | Default | In the file | Meaning |
|---|---|---|---|
| `start_prob` | `0.5` | same | From this speech probability a frame counts as talking. |
| `end_prob` | `0.35` | same | Below this a frame counts as silence. |
| `start_frames` | `3` | same | Speech frames in a row that start an utterance. |
| `speaking_start_prob` | `0.75` | same | The stricter `start_prob` while Nova speaks, so that her own voice from the speakers does not count. |
| `speaking_start_frames` | `6` | same | The stricter `start_frames` while Nova speaks. |
| `end_ms` | `700` | `480` | This much silence ends an utterance. |
| `preroll_ms` | `300` | same | Sound kept from just before the start, so that first words are not cut. |
| `max_utterance_s` | `30` | same | Longer talk is split. Whisper works on 30 second windows. |
| `tail_keep_ms` | `250` | same | Silence kept at the end. The rest is cut before Whisper. |
| `min_speech_frames` | `4` | same | With fewer clear speech frames it is noise and is thrown away. |
| `min_peak` | `0` | `0.014` | Sound that never gets louder than this is thrown away. `0` switches the check off. |

## `[smart_turn]`

A small model that tells whether a sentence is finished. Without the model file she goes by silence alone.

| Key | Default | In the file | Meaning |
|---|---|---|---|
| `enabled` | `true` | not listed | Use it. |
| `model_path` | `"models/smart-turn-v3.2-cpu.onnx"` | not listed | The model file. |

## `[reactions]`

Hears laughter, cheering and sighs. Without the model file this is off.

| Key | Default | In the file | Meaning |
|---|---|---|---|
| `enabled` | `true` | same | Use it. |
| `model_path` | `"models/ced-tiny-audio-tagging.onnx"` | same | The model file. |
| `min_score` | `0.4` | same | Lower catches more laughs, and more false ones. |

## `[emotes]`

How people take her gestures, faces and moves. The results are on `/learning`.

| Key | Default | In the file | Meaning |
|---|---|---|---|
| `enabled` | `true` | same | Notice it, remember it, and lean towards what lands. |

## `[asr]`

Whisper, which writes down what it hears.

| Key | Default | In the file | Meaning |
|---|---|---|---|
| `model_path` | `"models/ggml-large-v3-turbo-q5_0.bin"` | same | The Whisper model. Without it Nova cannot start. |
| `partial_interval_s` | `0.3` | same | Seconds between two live guesses while someone talks. |
| `threads` | `8` | same | Processor threads. |
| `final_beam_size` | `5` | same | Candidates compared for the final text. Live guesses always use 1. |
| `initial_prompt` | `""` | `"Nova, VTuber, Mumble, Discord, stream, chat."` | Words to expect. Use names only: whole sentences came back as things people said. |
| `normalize_audio` | `true` | same | Make quiet clips louder before Whisper. |

## `[ui]`

The pages.

| Key | Default | In the file | Meaning |
|---|---|---|---|
| `port` | `8765` | same | Port on `127.0.0.1`. The address itself cannot be changed. |

## `[llm]`

The language model she talks with.

| Key | Default | In the file | Meaning |
|---|---|---|---|
| `backend` | `"api"` | same | `api` is any server that speaks the OpenAI API. `codex-cli` runs the installed Codex program. Anything else is an error. |
| `base_url` | `"http://127.0.0.1:8080/v1"` | same | Address of the server, up to and with `/v1`. |
| `model` | `"qwen4-35b-a3b-uncensored"` | same | Name of the model on that server. |
| `api_key_env` | `""` | same | Name of the environment variable with the key. May be empty for `127.0.0.1` and `localhost`. Any other address needs it. |
| `reasoning_effort` | `"off"` | same | How long the model may reason before a reply: `off`, `low`, `medium`, `high`. |
| `reasoning_budget_tokens` | not set | not listed | Most reasoning tokens per request, for servers that know this option. `0` ends reasoning at once. |
| `temperature` | `0.8` | `0.88` | Higher is more varied. |
| `max_tokens` | `600` | `180` | Longest reply, in tokens. |
| `timeout_s` | `30` | same | Seconds before a request is given up. |
| `slot_id` | not set | not listed | Slot of a llama.cpp server. Nova sets this herself: 0 for replies, 1 for thinking. |
| `warm_idle_s` | `480` | same | Wake a local model after this long without use, while she is in a call or a page is open. `0` means never. |
| `vision` | `"auto"` | same | Whether the model reads pictures. `auto` asks a local server. A remote model needs `on`. `off` means no. |
| `one_system` | `false` | not listed | For models that take instructions only at the start. Later ones are sent as notes. |
| `extra_body` | `{}` | not listed | A table that is sent as it is with every request, for options that only one provider has. |

## `[[brains]]`

More models to choose from under "Nova's brain" on the console. Each `[[brains]]` block adds one. The model in `[llm]` is always the first choice. They only count when `[llm] backend` is `api`. A block with an empty or repeated key, or with a missing API key, is left out with a message. The choice is kept in the file `brain-choice` next to `memory_db`.

| Key | Default | In the file | Meaning |
|---|---|---|---|
| `key` | `""` | `"qwythos"` | Short name for the choice. `main` is taken by `[llm]`. |
| `label` | `""` | `"Qwythos 9B"` | Name on the console. |
| `note` | `""` | `"On this computer, through TabbyAPI. Free. The first reply after a break is slow."` | One line below the name. |
| `thinks` | `false` | `true` | Let the model reason, but only for her own thinking and never for a reply. |

## `[brains.llm]`

The model of the `[[brains]]` block above it. It takes the same keys as [`[llm]`](#llm), with the same defaults. It does not inherit anything from `[llm]`.

## `[brain]`

Memory, skills and timing.

| Key | Default | In the file | Meaning |
|---|---|---|---|
| `enabled` | `true` | same | Without it Nova only writes down what she hears. |
| `memory_db` | `"data/memory.db"` | same | The memory file. |
| `persona_path` | `"persona/actor.md"` | same | Who she is. Read again every turn. A built-in copy is used when the file is missing. `topics.md` is read from the same folder. |
| `skills_dir` | `"skills"` | same | Skills that ship with Nova. Nova never writes here. |
| `own_skills_dir` | `"data/skills"` | same | Skills she learned. A file here takes the place of the one with the same name above. |
| `turn_gap_ms` | `600` | same | Wait after the last sentence, in case someone goes on. |
| `recent_turns` | `12` | same | Turns of this session sent with each request. |
| `k_facts` | `6` | same | Remembered facts per turn. |
| `k_past_turns` | `4` | `2` | Lines from earlier sessions per turn. |
| `max_memory_distance` | `0.5` | `0.38` | Memories further away than this stay out. Lower is stricter. |
| `max_skills` | `2` | same | Skills picked per turn, besides those that are always on. |
| `min_skill_similarity` | `0.72` | same | How well a skill has to fit to be picked. |
| `fact_merge_distance` | `0.08` | same | A new fact this close to an old one replaces it. |
| `thinker_effort` | `"medium"` | `"off"` | Reasoning for her own thinking in the background: `off`, `low`, `medium`, `high`. |
| `proactive` | `true` | same | May she bring something up by herself. |
| `idle_s` | `25` | same | Silence before that. |
| `proactive_cooldown_s` | `90` | same | Least time between two such lines. |
| `summarize_every_turns` | `16` | same | Turns that become one diary entry. |
| `story_max_chars` | `3600` | same | Longest story of earlier talks in the prompt. Older parts are made shorter. |
| `memory_half_life_days` | `30` | same | An unused memory counts half as fresh after this long. Nothing is deleted by it. |

## `[brain.talk]`

How she keeps a talk going.

| Key | Default | In the file | Meaning |
|---|---|---|---|
| `avoid_repeats` | `true` | same | Leave out a sentence that says one of her recent lines again. |
| `remember_lines` | `60` | same | Her own lines that count as recent, also from earlier sessions. |
| `min_topics` | `4` | same | With fewer topics left she thinks of new ones. |
| `topic_rest_days` | `14` | same | A topic she brought up stays away this long. |
| `unanswered` | `2` | same | Times in a row she brings something up without an answer. Each wait is twice the one before. |
| `stream_unanswered` | `6` | same | The same on a livestream. |
| `stream_idle_s` | `12` | same | Silence before a topic on a livestream. |
| `stream_gap_s` | `30` | same | Least time between two topics on a livestream. |
| `busy_voices` | `2` | same | From this many people talking she leaves the room to them. |
| `busy_window_s` | `90` | same | The time in which those people are counted. |
| `busy_idle_s` | `75` | same | Silence before a topic in a busy room. |
| `busy_gap_s` | `300` | same | Least time between two topics in a busy room. |
| `hush_min` | `10` | same | Told to be quiet, she brings nothing up for this many minutes. She still answers. |
| `curious` | `true` | same | Get to know new people, and ask people she knows how they are. |
| `max_questions` | `4` | same | Questions she asks one new person by herself in a session. |
| `stale_after_s` | `4` | same | A finished reply that waited this long while people talked on is not said. |

## `[mood]`

Her mood and how fast it settles.

| Key | Default | In the file | Meaning |
|---|---|---|---|
| `baseline_valence` | `0.05` | same | Where happiness settles, from -1 to 1. |
| `baseline_energy` | `0.55` | same | Where energy settles, from 0 to 1. |
| `baseline_label` | `"flirty"` | same | The word for that mood. |
| `half_life_s` | `900` | `300` | Happiness is halfway back after this long. |
| `energy_half_life_s` | `35` | `60` | The same for energy. |
| `max_step` | `0.1` | `0.18` | Largest change that one reply can make. |

## `[computer]`

What she may do on the computer. Today every action is only written down, never carried out.

| Key | Default | In the file | Meaning |
|---|---|---|---|
| `enabled` | `true` | same | Off refuses everything above tier 0. |
| `backend` | `"dry-run"` | same | Not used. It is always a dry run. |
| `allow_tier2_bridges` | `false` | same | Allow OSC parameters and OBS scenes, for the targets below. |
| `allow_targets` | `[]` | same | Names of those targets. |
| `allow_tier3_input` | `false` | same | Allow keys, typing and clicks, for the windows below. |
| `allow_windows` | `[]` | same | Names of those windows. |

## `[avatar]`

Her body.

| Key | Default | In the file | Meaning |
|---|---|---|---|
| `enabled` | `true` | same | Off refuses every avatar command. |
| `backend` | `"dry-run"` | same | `dry-run`, or `osc` to send OSC as well. Anything else gives a message and a dry run. |
| `osc_addr` | `"127.0.0.1:9000"` | same | Where OSC goes. |
| `vrm_path` | `"assets/avatars/default.vrm"` | same | The avatar to start with. Each folder next to it that holds a `.vrm` file is one more avatar on the avatar page. |
| `animations_dir` | `"assets/animations"` | same | Folder with `.vrma` clips. |
| `face_policy` | `"auto"` | same | Where face motion comes from: `auto`, `heuristic` (from the sound alone) or `neurosync` (a model, or the sound alone when it cannot be loaded). |
| `neurosync_dir` | `"models/neurosync"` | same | Folder with the NeuroSync model. |
| `spring_stiffness` | `1` | same | Stiffness of hair and cloth. This and the next three are starting values. A change on the page lasts until a restart. |
| `talk_amplitude` | `1` | same | Size of her motion while she talks. |
| `gesture_amplitude` | `1` | same | Size of her gestures. |
| `idle_sway` | `1` | same | Size of her motion while she waits. |

## `[voice]`

Her voice.

| Key | Default | In the file | Meaning |
|---|---|---|---|
| `enabled` | `false` | `true` | Without it she only answers in text. |
| `backend` | `"elevenlabs"` | same | `elevenlabs`, or `dry-run` for a silent stand-in. Anything else leaves the voice off. |
| `api_key_env` | `"ELEVENLABS_API_KEY"` | same | Name of the environment variable with the ElevenLabs key. |
| `voice_id` | `"FGY2WhTYpPnrIDTdsKH5"` | `"1RgOAZT1cscKjTFOVVW6"` | The voice. It is read again while Nova runs, and the voice list on the console writes it. |
| `model_id` | `"eleven_v4_turbo"` | same | The ElevenLabs model. |
| `stability` | not set | not listed | 0 to 1. Lower varies more. Not set leaves it to ElevenLabs. |
| `sample_rate` | `24000` | same | Samples per second of the sound. |
| `sink` | `""` | same | PipeWire output. Empty means the system default. `listen --voice-sink` wins over this key. |
| `filler_after_ms` | `1800` | `2600` | When a reply takes longer, she says a short filler first. |
| `filler_cooldown_s` | `25` | `45` | Least time between two fillers. |
| `speaker_timeout_s` | `10` | same | When the model takes longer, she says that she lagged. A model that is still loading gets more time. |

## `[operator]`

Decides whether a line is for her, whether someone is done, and what she does when someone talks over her.

| Key | Default | In the file | Meaning |
|---|---|---|---|
| `enabled` | `true` | same | Without it only simple rules are used. |
| `backend` | `"auto"` | same | `auto` uses Jev when its key is set and local rules otherwise. `local` uses only the rules. `jev` uses Jev, and the rules when it fails. |
| `base_url` | `"https://api.typesafe.ai"` | same | Address of the Jev service. |
| `model` | `"jev-1.14.0"` | same | Jev version. |
| `api_key_env` | `"TYPESAFE_API_KEY"` | same | Name of the environment variable with the Jev key. |
| `timeout_ms` | `350` | same | After this long the local rules decide. |
| `turn_complete_yes` | `0.7` | same | From this score on, someone is done. |
| `turn_complete_no` | `0.3` | same | Below this score they will go on. |
| `addressed_yes` | `0.65` | same | Not used. |
| `addressed_no` | `0.3` | same | Below this score the line is not for her. |
| `wants_floor_yes` | `0.7` | same | From this score on, someone wants her to stop. |
| `wants_floor_no` | `0.35` | same | Below this score she goes on. |
| `interject_yes` | `0.6` | same | From this score on, someone who cuts in stays on the topic: she answers and then goes on with her line. |
| `comedic_yes` | `0.72` | same | From this score on, she may answer a line that was not for her, because a joke fits. |
| `chime_in_cooldown_s` | `25` | same | Least time between two lines nobody asked for. |
| `hold_extra_ms` | `650` | same | Extra wait when someone does not seem done. |
| `ignore_unknown_speakers` | `false` | not listed | Ignore voices she does not know. `[identity] unknown_mic_policy = "ignore"` switches it on too. |

## `[safety]`

Every line she speaks goes through this check, which also stops API keys and home folder paths. It covers her voice, not the text shown in the console. A blocked term split over two spoken clauses is not caught.

| Key | Default | In the file | Meaning |
|---|---|---|---|
| `enabled` | `true` | same | `false` switches the whole check off, including the one for keys and paths. |
| `blocked_terms` | `[]` | same | Words that are never spoken. Case does not matter, and parts of longer words match too. |
| `replacement` | `"Filtered."` | same | Said instead of the whole clause. |

## `[audit]`

A queue where a person can look at replies before they are said. Off by default, and there is no page for it yet.

| Key | Default | In the file | Meaning |
|---|---|---|---|
| `enabled` | `false` | same | Use it. |
| `db_path` | `"data/audit.db"` | same | Its database. |
| `freshness_ttl_s` | `45` | same | A held reply is too old after this long. |
| `label_retention_days` | `30` | same | Labels are deleted after this many days. |

## `[identity]`

Who is talking on the local microphone. In a call this is off, because the call says who talks.

| Key | Default | In the file | Meaning |
|---|---|---|---|
| `enabled` | `true` | same | Use voice recognition. |
| `owner_name` | `"Host"` | same | Name of the person she belongs to. |
| `model_path` | `"models/ecapa-any-length.onnx"` | same | The model file. Without it voice recognition is off. |
| `match_threshold` | `0.3` | same | How alike two voices must be to count as the same. |
| `auto_enroll_owner` | `true` | same | When no owner voice is saved, take the voice that talks on the microphone as the owner's. |
| `untrusted_mic` | `false` | not listed | Treat the microphone as a stranger's. Calls and `listen --remote-audio` always do. |
| `unknown_mic_policy` | `"tag"` | same | `tag` marks unknown voices, `ignore` drops what they say. |

## `[situation]`

What kind of talk it is.

| Key | Default | In the file | Meaning |
|---|---|---|---|
| `mode` | `"auto"` | same | `auto`, `direct`, `voice_call`, `video_call` or `livestream`. Anything else counts as `auto`. |
| `poll_interval_s` | `4` | same | Seconds between two looks. At least 1. |
| `chat_cooldown_s` | `8` | same | Least time between two answers to live chat. |

## `[evolve]`

Learning from past sessions. Nothing it suggests counts until the owner approves it on `/learning`. The choice of model and the idle switch on that page are kept in `learning-settings.json` in `dir`, and then win over `model`, `base_url` and `idle`.

| Key | Default | In the file | Meaning |
|---|---|---|---|
| `base_url` | `"http://127.0.0.1:8080/v1"` | same | Address of the model that reviews past replies. It must be this computer or the provider in `[llm]`, because it reads recorded talk. |
| `model` | `""` | same | Name of that model. Empty means learning is off. |
| `api_key_env` | `""` | same | Name of the environment variable with its key. Empty uses the one from `[llm]` for the same provider. |
| `reasoning_effort` | `"off"` | same | Reasoning for that model. |
| `auto_apply` | `false` | same | Only for the command `evolve run`: write an edit that passed every check without asking. |
| `dir` | `"data/evolve"` | same | Where suggestions are kept. |
| `parallel` | `1` | same | Requests at the same time. |
| `max_calls` | `600` | same | Most model calls in one run. |
| `idle` | `false` | same | Learn by herself while nobody talks with her. |
| `idle_after_min` | `20` | same | Minutes without talk before that. |
| `idle_every_h` | `6` | same | Least hours between two such runs. |
| `idle_daily_tokens` | `1000000` | same | Most tokens for such runs in 24 hours. |

## Secrets and other environment variables

Nova looks in the environment first, then in a file named `.env` in the working folder. `.env` is git-ignored.

Keys. The config holds the name of the variable, never the key:

| Variable | Named by | For |
|---|---|---|
| `ELEVENLABS_API_KEY` | `[voice] api_key_env` | Her voice |
| `TYPESAFE_API_KEY` | `[operator] api_key_env` | The Jev turn-taking judge. Without it local rules decide |
| `NOVA_LOCAL_LLM_KEY` | `[brains.llm] api_key_env` in this repository | The second model on the console |
| any name you choose | `[llm]`, `[brains.llm]` or `[evolve] api_key_env` | A model server that needs a key. The container files pass on `OPENAI_API_KEY` |

Paths and programs. These are read from the environment only, not from `.env`:

| Variable | Default | For |
|---|---|---|
| `NOVA_STAGE_DIR` | `stage` | Folder of the built 3D stage |
| `NOVA_MUTE_SETTINGS` | `data/mutes.json` | Where mutes are saved |
| `NOVA_MUMBLE_PYTHON` | `data/mumble-venv/bin/python` | Python for the Mumble helper |
| `NOVA_DISCORD_NODE` | `node` | Node for the Discord helper |
| `NOVA_BROWSER` | `chromium` | Browser that draws her camera picture in a call |

`compose.yaml` has its own variables, such as `NOVA_CONFIG` and `NOVA_DATA`. See [CONTAINER.md](CONTAINER.md). Nova also sets a few `NOVA_` variables for herself when she restarts to join or leave a call. Do not set those. Names that begin with `NOVA_EVAL_` and `NOVA_TEST_` belong to the tests.
