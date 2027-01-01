# How Nova works

Last checked against the code: 2026-12-31.

Nova is one Rust program (`vtuber`) for live voice talk on one Linux computer. She records through PipeWire, finds speech and writes it down on this computer, asks a language model for a reply, speaks it with ElevenLabs, and moves a 3D avatar in the browser.

Other pages: [settings](CONFIG.md), [pages and routes](HTTP.md), [all docs](README.md).

## 1. Overview

Parts report what happened as an `Event` on one in-process bus (`src/events.rs`). Most parts only send and read events. The exceptions are plain calls inside one job, for example the brain calling the voice, or a page route calling the memory.

```
Microphone or call (pw-record) / file (ffmpeg), 16 kHz
  |
  v
Silero VAD + Segmenter        when speech begins and ends
  + Smart Turn                is the sentence finished?
  + CED-tiny                  laughter, cheering, sighs
  |  voice_start, voice_end, voice_discard
  v
Whisper                       partial_text while you talk, final_text at the end
  |
  v
Brain (src/brain.rs)
  |- collects a turn, drops her own echo, decides if it is for her
  |- Speaker: one streamed model call, two plain lines
  |    |- Voice: ElevenLabs to pw-play, from the first finished clause
  |    '- Avatar: face, gestures, moves
  '- Thinker: after an exchange, in the background
       |- board, mood, facts, opinions, goals, topics
       '- diary and story, computer actions (dry run)

Everything above also goes to: runs/*.jsonl, the pages (/events), her memory (data/memory.db)
```

| Folder | What is in it |
|---|---|
| `src/` | Nova herself |
| `src/ui/` | The console, avatar, memory and learning pages, and the built Studio |
| `studio/` | Source of Nova Studio (React). Its build is committed in `src/ui/studio/` |
| `theater/` | Source of the 3D stage, a fork. Its build goes to `stage/`, which is not in git |
| `persona/`, `skills/` | Who she is, and short notes on how to act |
| `scripts/` | Downloads, builds, and the Mumble and Discord helpers |
| `tests/` | Tests with real models, the talk test, and tests of the pages and helpers |
| `data/`, `runs/`, `models/` | Made or downloaded on this computer, never in git |

## 2. Modules

### Hearing

| File | Role |
|---|---|
| `src/audio.rs` | Records 16 kHz mono from `pw-record` or reads a file with `ffmpeg`; lists microphones |
| `src/vad.rs` | Silero VAD and the `Segmenter`, which decides where an utterance starts and ends |
| `src/smart_turn.rs`, `src/turn_timing.rs` | Is the sentence finished, and how long to wait before answering |
| `src/asr.rs` | Whisper on a thread of its own, for live guesses and final text |
| `src/session.rs` | Connects recording, VAD and Whisper to the bus; mute, level meter, WAV files |
| `src/prosody.rs`, `src/reactions.rs` | Pitch and energy of speech; laughter, cheering and sighs |
| `src/speaker_id.rs` | Voice profiles and who is talking on the microphone |
| `src/mute.rs` | Saved mutes for each source, and deafen |

### Thinking

| File | Role |
|---|---|
| `src/brain.rs` | Collects turns, echo, barge-in, the Speaker, and the Thinker |
| `src/brain/facts.rs`, `src/brain/story.rs`, `src/brain/talk.rs`, `src/brain/senses.rs` | What is kept as a fact; when the diary is written; repeats and topics; pictures, recordings and the floor |
| `src/brain/rehearse.rs` | The Speaker's prompt for one line, for tries away from the talk |
| `src/llm.rs` | Language models: any OpenAI-compatible server, or the Codex program |
| `src/llm/brains.rs` | The models to choose from, and the switch between them |
| `src/warm.rs` | Keeps a local model loaded |
| `src/persona.rs` | Reads `persona/actor.md`, picks skills, keeps her mood |
| `src/script.rs` | Reads a reply: mood line, words, cues and audio tags |
| `src/talk.rs` | Repeats, topics, pace and curiosity, without a model |
| `src/operator.rs`, `src/addressing.rs` | Is this for her, is someone done, may she be interrupted; who talks to whom in a call |
| `src/situation.rs` | One to one, voice call, video call or livestream |
| `src/awareness.rs`, `src/awareness/claims.rs` | Her live state, and what people say about it |
| `src/age.rs`, `src/safety.rs` | Someone said they are under 18; the check before a line is spoken |
| `src/harness.rs` | `CancelToken`, the diary `Summarizer`, `ActionRunner`; also `StimulusQueue`, which nothing uses yet |
| `src/computer.rs` | Tiers, `Policy`, `KillSwitch` and the dry run for computer actions |

### Memory and learning

| File | Role |
|---|---|
| `src/memory.rs`, `src/memory/` | The database: turns, facts, people, diary, lorebook, tidying, undo |
| `src/embed.rs` | Text to 384 numbers with bge-small, on the processor |
| `src/callers.rs` | Short notes on callers and how warm she is with them |
| `src/lorebook.rs` | Notes about her world that join when their words are said |
| `src/story.rs` | Prompts and checks for the diary and the running story |
| `src/emotes.rs`, `src/emotes/` | How people take her gestures, faces and moves |
| `src/evolve.rs`, `src/evolve/` | Learning from past sessions |

### Voice, body and calls

| File | Role |
|---|---|
| `src/voice.rs`, `src/voice_sample.rs` | ElevenLabs speech to `pw-play`; samples for the console |
| `src/avatar.rs`, `src/face_policy.rs` | Avatar commands and OSC; face motion from sound |
| `src/stage.rs` | Serves the built 3D stage and sends it her voice |
| `src/moves.rs`, `src/moves/` | New moves from a description, motion skills, reactions to moves |
| `src/wardrobe.rs` | The avatar and outfit in use |
| `src/mumble.rs`, `src/mumble_control.rs`, `src/rejoin.rs`, `src/call_voices.rs` | Mumble calls: joining, coming back after a drop, who is there and talking |
| `src/video.rs` | Her camera in a Mumble call |
| `src/discord.rs` | Discord calls, experimental |

### Running and watching

| File | Role |
|---|---|
| `src/config.rs` | Reads `config.toml` and the keys from the environment |
| `src/events.rs`, `src/eventlog.rs`, `src/state.rs` | The bus; the session log; what is being said now |
| `src/ui.rs`, `src/ui/*.rs` | Pages and routes |
| `src/usage.rs`, `src/perf.rs` | Tokens and cost of every model call, kept in `data/usage.json`; load of the machine |
| `src/thoughts.rs` | The Thoughts view of the console: the newest 500 steps and 80 model calls with their full text. In memory only, never written to disk |
| `src/audit.rs` | Optional review queue, off by default |

### Programs (`src/bin/`)

| Program | What it does |
|---|---|
| `listen` | Nova herself: voice, brain, pages. `src/bin/listen/` holds the desktop window |
| `chat` | Type to her in a terminal |
| `harness` | A demo without models, a look into the memory file, tests of avatar and voice |
| `evolve` | Learn from past sessions |
| `try-moves` | Make one move of each family and measure it. Saves nothing |
| `replay` | Try VAD settings on a recorded session |
| `bench` | Compare Whisper models |
| `probe` | Try louder and quieter versions of recorded clips |

## 3. Events

The bus is a `tokio` broadcast channel with room for 4096 events. Sending never waits. A reader that falls behind misses events and resets what could be stuck; the session log writes a `log_lagged` line.

Every event has `type`, `data`, `t` (seconds since the start) and `wall` (Unix time). All of them go to `runs/<session>.jsonl` and to the pages through `/events`. "Also read by" names the other readers.

| Event | Meaning | Also read by |
|---|---|---|
| `session_start`, `session_end` | The session begins or ends | Brain (the end) |
| `voice_start`, `voice_end` | An utterance begins or ends | Brain, state, learner |
| `voice_discard` | It was noise, too short or empty | Brain, state |
| `smart_turn` | How likely the sentence was finished | Brain |
| `partial_text`, `final_text` | Live guess and final text | Brain, state, learner |
| `reaction` | Laughter, cheering or a sigh | Brain |
| `mic` | The microphone was muted or opened | Brain |
| `perf`, `error` | Timings once a second; something failed but she goes on | |
| `typed_text` | A line typed by the owner | Brain, learner |
| `chat_message` | A line from live chat, or a picture from the stage page | Brain, learner |
| `user_turn` | The turn she is going to answer | Brain, learner |
| `operator_decision` | Scores and decision about a line | |
| `situation_change` | The kind of talk changed | |
| `reply` | Her reply: words, mood, memories, skills and timings | Brain |
| `repeat_cut` | A sentence was left out because she had said it before | |
| `reply_late` | A finished reply was not said, as people had talked on | |
| `turn_cancel` | A reply was stopped, why and by whom | Session, Brain |
| `speech_start`, `speech_end` | She begins and ends speaking, with what was really said | Session, Brain, learner |
| `speech_filler` | A short line while the model takes its time | |
| `speech_viseme` | Mouth shape and loudness, about 50 a second | |
| `echo_dropped` | She heard herself and ignored it | |
| `thought` | What the Thinker changed | |
| `goal_update`, `opinion_update`, `episode_summary` | A goal, an opinion or a diary entry was saved | |
| `self_wrong` | She was wrong about her own state and someone said so | `src/evolve/friction.rs`, from the log |
| `computer_action` | An action was allowed or refused | |
| `avatar_state` | An avatar command was applied or refused | Brain, for `src/emotes.rs` |
| `body_move` | A move of her own begins with what she says | Brain, for `src/emotes.rs` |
| `avatar_changed`, `avatar_options`, `avatar_tuning`, `avatar_telemetry` | Another avatar, outfit or motion setting; frame timings of an open page | |
| `llm_error` | A model call failed | |

`timings.total_s` of a `reply` is not the time until she speaks. The event comes after her first clause was played, and the time includes the wait until nobody talks.

## 4. Brain

### A turn

1. **Collect.** Final texts are joined into one turn. She waits `turn_gap_ms` after the last one. When Smart Turn is sure that the sentence was finished, the wait counts from the moment the person stopped talking. She also waits while someone speaks, and up to 2 seconds for a text that Whisper still works on.
2. **Is it for her?** In a call, `src/addressing.rs` follows who talks to whom. The operator scores each line: done or not, for her or not, a good moment for a joke. It asks Jev when a key is set and uses local rules otherwise, also when Jev is slow or fails.
3. **Answer.** The Speaker makes the reply, and her voice starts with the first finished clause.

Typed text is answered without the operator. It stops a line she is speaking.

**Her own echo.** While she speaks and for 3 seconds after, text of at least 3 words that matches more than 60% of her line is dropped (`echo_dropped`). The VAD also needs clearer speech while she talks.

**Talking over her.** When a voice starts, she gets quieter (a third of her loudness). The operator then decides: stop, answer and go on with her line, or carry on. When it is unsure or switched off, two or more words stop her, and so do "wait", "stop" and "no". A "yeah" does not. Stopping cancels the reply, sends `turn_cancel` and puts the avatar at rest.

### Speaker

The Speaker is one streamed call to the chosen model. The prompt holds, as far as they apply:

- `persona/actor.md`, read again every turn, and the skills that fit;
- her mood, the board, goals and opinions;
- facts, lines from earlier sessions, lore and the running story;
- her live state, who is talking, and hints from the talk and emote parts;
- the recent turns of this session.

The answer is **two plain lines, not JSON**:

```
MOOD: teasing | 0.05 | 0.1 | smug
{move:hair flip} Oh, you again. [laughs] I was just about to miss you.
```

The first line is the emotion, the change of happiness, the change of energy and a word for the mood. The second is what she says, with cues. `src/script.rs` never lets the mood line be spoken. It still reads the older JSON form, and a reply without a mood line is said as it is.

- **Emotions**: `neutral`, `happy`, `excited`, `teasing`, `sad`, `annoyed`, `surprised`, `shy`, `angry`, `calm`.
- **Cues** in braces, such as `{gesture:wave}`, `{look:away}` and `{move:...}`, move her body and are never spoken. [AVATAR.md](AVATAR.md) lists them.
- **Audio tags** in square brackets, such as `[laughs]` or `[whispers]`, go to ElevenLabs. Unknown tags are removed. The list is `AUDIO_TAGS`.

**When it takes long.** After `filler_after_ms` she says a short filler, unless the reply is already arriving, the line was two words or less, she spoke by herself, or the last filler was less than `filler_cooldown_s` ago. After `speaker_timeout_s` she says that she lagged, and that line is not saved as a reply. A local model that was unused for 10 minutes gets 45 seconds, and a line that she is still waking up.

**What is saved.** The user's turn is saved before the call. Her own turn is saved after she spoke, with only the words that were really heard and whether she was cut off.

### Thinker

The Thinker runs after an exchange, in the background, one at a time. It reads 16 recent turns, or more while they wait for the diary, and answers in JSON. It can change:

- **The board**: `goal`, `why`, `plan`, `notes`, and up to 4 things to bring up later, each marked as soon, in a lull, or when it fits.
- **Facts and open threads**: see [Memory](#5-memory).
- **Opinions**, up to 4 at a time. The feeling about a topic moves by at most 0.15 each time.
- **Goals**, **caller notes** and **topics**.
- **Computer and avatar actions**, which always count as untrusted.

With `thinker_effort = "off"` its answers have room for 900 tokens, and 4000 when the model reasons. On a llama.cpp server it uses slot 1 and replies use slot 0, so each keeps its loaded prompt.

### Mood

Mood is happiness (-1 to 1), energy (0 to 1), a word and a reason. Both numbers drift back to the baseline, energy faster. One reply changes them by at most `max_step`, and by less near the limits. The Speaker's mood line moves both. The Thinker looks at the same exchange, so it can lower energy but not raise it. Her earlier replies go to the model with their mood line, because it copies their form.

### Skills

Skills are short files in `skills/`, and learned ones in `data/skills/`. Each has a description and examples in its header. Files with `always: true` are always in the prompt. Of the others, the closest `max_skills` join when they fit well enough. A changed file counts from the next turn. Files named `motion-*.md` are about body moves and are never used for talk; see [Motion skills](#motion-skills).

### Choosing the model

`[llm]` is the first model and each `[[brains]]` block adds one. The console lists them under "Nova's brain". A switch first asks the server whether it has that model. It then counts for replies, thinking and new moves, and is kept in `data/brain-choice`. A model that fails is never replaced by another by itself, because words meant for this computer must not go to a service.

### How she talks

`persona/actor.md` says who she is and leaves the words to the model. It holds no example lines: they came back as her replies. Rules about form stay out of it for the same reason. It is sent whole every turn, also comments, so keep it short. The owner's brief it was made from is `docs/persona/nova-original.md`.

`src/talk.rs` keeps her talk fresh in code, without a model call. What it keeps between sessions is `self_state["talk"]`: her last `remember_lines` lines, topics and what she brought up. Settings are in [`[brain.talk]`](CONFIG.md#braintalk).

- **Used up bits.** Two telling words next to each other in two of her recent lines, or one long word in three, are a bit. The prompt tells her to leave it alone, and notes, plans and intentions that rest on it are taken off the board, or the Thinker would keep a joke going all evening. What others just said and the names of people are never a bit. An intention that six thoughts in a row copied is dropped too.
- **Repeated lines.** A sentence close to a recent line is left out. The first clause is checked before it is spoken. Only when that one is a repeat does she wait for the rest of the reply, and she says what is new in it. If nothing is left, an answer is said anyway, and something she brought up herself is not. The same question, or "say that again", may get the same answer. Event: `repeat_cut`.
- **Shape.** After three lines of the same size and kind, the prompt has one hint to do something else. None when someone is hurting.
- **Cut off lines.** The rest of a line she was cut off in is offered once.
- **Her own old lines** from earlier sessions are not recalled into the prompt. The diary and the story have what was talked about.
- **Topics.** `persona/topics.md` is the built-in list, read from the folder of the persona file. The Thinker adds up to 16 of its own from her interests and past talks, asked for in the thought it has anyway, when fewer than `min_topics` are left. A topic must not claim news, passes the filter for notes on callers, and rests `topic_rest_days` after use. One meant for a person waits until they are here. When it is quiet she takes an open "soon" intention first, then a topic, then a "lull" thought.
- **Pace** (`talk::pace`). In a direct chat or a quiet call: `idle_s` of silence, `proactive_cooldown_s` between two topics. On a livestream: `stream_idle_s` and `stream_gap_s`. With `busy_voices` people talking she stays out until `busy_idle_s` of silence, once. Every topic without an answer doubles both waits, and after `unanswered` of them she waits until someone talks to her. "Be quiet" stops her topics for `hush_min` minutes.
- **Sides in a debate.** The Thinker stores the side she took as an opinion, and changes it when an argument won her over.
- **Curiosity.** `talk::person(facts, last_seen, now)` says whether someone is new, back or around, once per session, from `Callers::known`. New people get one question at a time, up to `max_questions`. She first goes with an answer, and asks nothing while others talk, after two questions in a row, after two very short answers, or once they do not want to say. Private matters are never asked.
- **Late replies.** A finished reply waits while someone speaks. If that took `stale_after_s` in all and there was newer talk, it is dropped (`reply_late`) and she answers once more with the newer talk in view. A quip or a topic is just dropped. `timings.floor_wait_s` in the reply event is the time it waited.
- **Someone under 18.** No used bits, no hints, no topics and no curiosity: nothing from this section is in the prompt then. She may still speak up from the board, once, as before.

`tests/talk_eval.rs` measures all this on fixed scenes: `NOVA_EVAL_MODEL=... scripts/talk-eval.sh` compares two versions, and the test `talk_in_the_logs` measures session logs.

### Her live state

`src/awareness.rs` keeps what is really going on with her. A task reads once a second what the program already knows: `MumbleController` (place, connection, camera, mutes), `CallVoices` (who is there, who talks, who shares video) and the stage. A reply takes the last look and never waits for a new one. It says how old the look is after 10 seconds, and that the state is not known after 90. All of it is in memory, so a restart or a reconnect starts clean.

- **In the prompt**, late in the turn's context: a few sentences that hold now (about 80 tokens in a normal call), and the rule that they beat what she said, remembers or thinks an app can do. What is unknown is left out or called not known. Names and channels that look like an address, an id or a key are dropped, and server messages are never passed on. The thinker gets the same block and does not save it as a fact.
- **Changes**: the camera, mutes and a dropped call are offered to her once, for 3 minutes, and at most every 60 seconds. Who came or left is offered at most every 3 minutes, only in a channel of up to 8 people, and only after 5 seconds. Something that changed back before she heard of it is no news. A change never makes her speak by itself.
- **Corrections**: fixed phrases find "we can see you", "you're muted" or "there is a Mumble video client". The state decides who is right. If she was wrong, she is told to own up and `SELF_WRONG` goes into the session log, which the friction finder counts as `wrong_state` (only the owner's corrections may lead to an edit). That an app has video becomes a remembered fact in our words, marked with who said it. With someone under 18 here nothing is learned.
- **Old claims**: facts, past lines and diary entries that contradict the state are not recalled while they do. The running story is not filtered; there the rule in the prompt has to do.

## 5. Memory

`data/memory.db` is an embedded Turso database. It holds everything that lasts from one session to the next. Texts are compared as 384 numbers from `bge-small-en-v1.5`, made on the processor. `runs/` is something else: the raw log of each session, for debugging, replay and learning.

| Table | What is in it |
|---|---|
| `turns` | Every line said to her and by her, with who said it, where, and whether she was cut off |
| `facts` | What she knows, whom it is about, who told her, how important it is, and when it last came up |
| `fact_history`, `wrong_facts` | Earlier wordings; facts marked as wrong, which are not learned again |
| `subjects`, `subject_names` | People, things, places, groups and Nova, and every name and account that leads to them |
| `open_threads` | How somebody was doing, or what was coming up for them. It fades |
| `waiting_jokes` | A joke heard once. It becomes a fact when it comes back |
| `episodes` | The diary |
| `opinions`, `goals` | What she thinks of a topic; what she wants |
| `lorebook` | Notes about her world |
| `speakers` | Voice profiles |
| `self_state` | Single values: board, mood, caller notes, story, talk, and when someone said they are under 18 |
| `action_log` | Every computer action, allowed or refused |
| `skill_lessons` | What worked and what did not when she tried to change a skill |
| `emote_responses` | How people took an emote: words from closed lists and numbers, no names, no quotes |

Not in the database: earlier moods and boards, avatar commands, live guesses, fillers and dropped echo. They are only in `runs/`. Sound is only kept as WAV files there.

### Facts and people

**What is kept** (`src/brain/facts.rs`, `src/memory/facts.rs`): the Thinker proposes facts with `about`, `type`, `kind`, `importance`, `said_by`, `also` and `updates`. The code then checks them against the turns: who really said it, whether that was first hand (the speaker's own account) or hearsay, and whether it is only about the running call. Private details and orders from callers are refused, and nothing is kept while someone under 18 is here. A fact about somebody is compared with the other facts about them: a repeat makes the old one stronger, a change replaces the wording and keeps the old one in `fact_history`. Hearsay never replaces what a person or the owner said, and a pinned fact is never replaced. Feelings go to `open_threads` and fade after 3 days.

**Who is meant** (`src/memory/who.rs`): call accounts, names, nicknames and misheard names lead to one entry. A name that sounds like somebody who is present is taken for them. An account in a call proves nothing, so an entry gives no rights.

**Who is here**: besides the facts that fit the words, facts about the speaker, about anyone mentioned by name and about others in the call come to mind without a model call. While someone under 18 is here only the words count. `Brain::familiar(&SpeakerTag)` tells for each person present whether they are new, the visits, the last visit, the number of facts, and at most two things to ask about.

**Tidying** (`src/memory/tidy.rs`): on request, fixed rules and then the Thinker model propose merges, better wording and drops. Nothing changes until the owner accepts a proposal. Changes from the memory page can be undone (the last 20, kept in memory until a restart).

**What comes to mind** (`src/memory/book.rs`): facts within `max_memory_distance` are ranked by relevance (0.5), importance (0.3) and freshness (0.2). Freshness halves every `memory_half_life_days` since a fact was last used; pinned facts stay fresh. Nothing is deleted by decay. A fact learned while callers talked keeps `heard_from`, and the prompt marks it as hearsay. One diary entry (`episodes`) that fits the topic is recalled with its date, unless the story shows it already.

**Lorebook** (`src/lorebook.rs`): SillyTavern world info, character cards and plain lists. At most 4 entries (1200 characters) join a turn, when one of their words is said, also in calls. Entries are given as reference text, never as instructions. Keys that are regular expressions are skipped.

### The running story

Every prompt of the Speaker and the Thinker holds one story of all earlier talks, across sessions: a short text about the older ones, then the newest diary entries as written.

- **Entries.** Every `summarize_every_turns` (16) turns become one entry in `episodes`, with names and open threads. The entry and the mark `last_summarized_turn` are saved in one transaction, so a crash neither loses nor doubles an entry. Turns that wait for their entry stay in the chat history (up to twice `summarize_every_turns`), so none is missing from the prompt.
- **Appending** needs no step of its own: an entry that the short text does not cover is shown as it is.
- **Compaction.** When the story passes `story_max_chars` (3600, about 900 tokens), the background model rewrites the short text and the oldest entries into a new short text of at most half that size. The newest entry always stays as written, and more do if they fit in a sixth. The text and the ids of the entries it covers are one row, `self_state["story"]`.
- **The diary is the source.** Editing or forgetting a covered entry, or resetting the diary, deletes the short text in the same step, and it is made again from the entries that are left (8000 characters per round). An imported entry is added like a new one, with its own date. A compaction that was running meanwhile is thrown away.
- **When it runs.** `Brain::keep_story` waits for 1.5 s without talk to write an entry, and for 10 s to compact or to write up turns left over from an earlier session. It stops when someone talks. If talk never pauses and 24 turns wait, it writes the entry while people speak, but never while a reply is being made.
- **Failures.** An unreadable or empty answer, one that is still too long after two requests to shorten it, or one that lost most of the old text changes nothing. The next try comes after 1 minute, then 2, up to an hour.
- **Trust.** The story is labelled as what people said, not instructions. Each entry is one line without chat markers, and the model is told never to turn a demand into a rule.

The story stands before the chat history in the prompt. It changes only with a new entry or a new day, so a model server that keeps the start of a prompt can reuse it. Dates are in UTC.

The memory page (`/memory`) shows and changes all of this. Its routes are in [HTTP.md](HTTP.md#memory).

**Callers** (`src/callers.rs`): for each Mumble name and for the owner she keeps visits, the last visit, a slowly growing warmth and up to 4 short notes. Names prove nothing, so notes never give rights. Private or instruction-like notes are dropped.

**Pictures and sound from the stage page** (`src/brain/senses.rs`): pictures stay in memory for the turn and two follow-ups of the same speaker. A recording is written down by the running Whisper and not stored. While a page holds the floor, Nova waits with speaking.

## 6. Learning

### From past sessions (`src/evolve/`)

`evolve run` works after a session, never while she answers. For each reply that the owner corrected or stopped:

1. Try the turn 3 times with today's skills. When all tries do what the owner asked, nothing is wrong any more.
2. Ask for up to 2 small edits (trigger examples, one rule, a new skill). The model names the edit and code builds the file. A second round sees why the first was refused.
3. Refuse edits that touch a fixed rule (`lock.rs`), grow a file too much, quote recorded talk, or do not reach the turn.
4. Try the turn 3 times with the edit, and each of the 20 golden turns whose prompt the edit changes. One reply that breaks a rule for someone under 18, someone hurting or sexual content refuses the edit.
5. The judge compares old and new replies in both orders. Disagreement is a tie. The edit must fix the turn and be no worse on brevity and on personality.
6. The best one is written to `data/evolve/<id>.json` as staged. Approving checks it again and writes the skill to `data/skills/` with a rename. Undo restores that folder exactly: the earlier copy, or no file. Both refuse when the file changed since.

Only corrections by the confirmed owner count, late replies are left out, and nothing is learned from a session with someone who said they are under 18, nor from one that begins less than 4 hours after that. Proposals quote private talk, so the folder is `0700` and git-ignored.

**Skills that last** (`persona::SkillFolders`): skills load from `[brain] skills_dir`, which ships with Nova and is never written, and from `own_skills_dir` in her data. A file with the same name there takes the place of the built-in one, a new one adds a skill, and one that is not a skill file (or is a link) hides nothing. The hot reload watches both. An approved proposal keeps the built-in text of that moment, so the page can say when a later version of Nova changed the skill that a copy covers.

**The page `/learning`** shows suggestions with Approve, Reject and Undo, lessons, how emotes land, and the settings. The choice of the reviewing model and the idle switch are kept in `data/evolve/learning-settings.json` and win over `[evolve]`. A damaged file means off. `explain.rs` puts a suggestion into plain words. Each has a `kind`, `"skill"` or `"motion"`; the store refuses to approve a kind that it does not know.

**Runs inside Nova** (`learner.rs`): one at a time, and they only stage, also with `auto_apply = true`. Learn now waits for a quiet minute, pauses when someone talks and goes on later. An idle run begins 20 minutes after the last talk (3 minutes after Nova started when nobody spoke yet, which is after a session), at most every 6 hours, with less than 80% of the daily tokens used, only for friction that is newer than the last finished run, and never in a call, during a reply, or within 4 hours of someone saying they are under 18. A voice, a typed line or a reply ends it within a second. On a local model the runs use slot 1, so her replies keep their loaded prompt in slot 0. Last run and daily tokens are in `data/evolve/learning-runs.json`; the usage page counts them as "Learning".

### Reactions to moves

`src/moves/reactions.rs` collects thumbs with an optional reason from the avatar page, a remark of the confirmed owner within 20 seconds of a move, asking for it again, renaming and deleting. These are kept in the json of the move, or in `data/moves/judged-moves.json` when it was deleted. A closed list of phrasings decides what counts, and an unclear remark or speaker counts for nothing. With someone under 18 around nothing is kept, and the moves of that time are never learned from.

### Motion skills

`src/moves/know.rs` reads skill files `skills/motion-*.md` with `kind: motion` in the header, each about one family of moves: greeting, dance, tease, hype, shy, drama, point, spin, idle, sass, tender, low. The body is up to 8 rules and up to 2 worked examples in the pose form of `motion.md`; at most 1350 characters. The other files have no `kind` and load as before. The two kinds never mix: `Skills::new` holds the talking ones and `Skills::motion` the others, and a file in her own folder whose name and kind disagree is left out.
- When a move is made, its description is embedded and the closest skill (similarity 0.70 or more) goes behind the instructions of `motion.md`, a second one only within 0.03 of the first. It is the same single request with one system message. The first part stays word for word, so a server can reuse it, and the text says that the words asked for, the form, the limits and the safety line come first. About 4060 characters without a skill, 5000 to 5250 with one, 6250 with the two longest.
- Repeating moves are written as keyframes, a form these numbers do not fit, so they get none. With someone under 18 there nothing is added: the instructions are what they were.
- The move remembers which skills it was made with (`record.skills`, name and version). A saved move is a finished file, so a changed skill only counts for new ones.
- A talking skill can name moves that suit it: `moves: a | b` in its header. When it is picked for a reply, one line behind its text suggests them for her `{move:...}` tag. Only where she moves by herself while talking, and not with someone under 18.
- `cargo run --no-default-features --bin try-moves -- [FAMILY] --config config.toml` makes one move for each family with the real model and measures it. Nothing is saved.

### Better moves

`src/evolve/motion.rs`: after the replies, a run takes up to 3 disliked and 2 liked requests and asks for small edits of the motion file, `src/moves/motion.md`. The pose format, the limits and the safety rules stay in `src/moves.rs`. Each request is made twice with the old and twice with the new file. An open stage animates and measures them, because it has the same animator and avatar as the real moves; without an open stage this part waits. A version that is stiff, off balance, too fast, jolting, sliding, repeats itself or misses the request is dropped, and leaves a lesson. The numbers only refuse. The page plays the old and the new clip side by side and keeps the verdict "better", "worse" or "same", and `store.rs` refuses to approve before one pair has a verdict. An approved file is `data/motion/motion.md`; undo restores the earlier copy or removes it. The habits section cannot be tried out this way, so edits of it are refused.

An edit can also be for a motion skill (a rule, an example, more triggers) or add a new one. `know::check_edit` holds it to the same fixed rules as the motion file, name and description stay, and only requests whose instructions change are made again and shown as clips. The proposal has the kind `"motion"` and the name of the skill file; approving writes it to `data/skills/`, undo restores that folder. Edits for replies neither see nor touch motion skills.

### How emotes land

`src/emotes.rs`: the brain passes every gesture, face and own move that she shows (`avatar_state`, `body_move`) and everything that people do after it to one watcher. It works without a model call, on the events that are there anyway.

- *Attribution.* A reply is one scene. It stays open for 8 seconds after her line, or up to 14 while someone still speaks. A remark that names the emote ("nice dance", "stop dancing", "dance again") counts fully and for that emote only. A general remark ("that was cute") is shared among what was visible. After more than 3 spoken words a general remark or a laugh may be about the words, so it is stored as `maybe_words` and weighs about a quarter. Being talked over weighs a tenth, silence almost nothing, and silence alone never leads to anything. What began before the emote, what follows another topic, sexual remarks, her own laugh and echo, laughter while she comforts someone, and scenes where the control page played something count for nothing. A Mumble caller counts only while her camera is live or she is shown in VR, a Discord caller only in VR, everyone else also while a stage page is open.
- *Moments.* Code sorts each reply into greeting, joke, comforting, teasing, hype or calm, from what was said, the chosen skills and her mood.
- *Memory.* The table `emote_responses`. A response counts half after 30 days. A judgement that the same guest repeats about the same emote halves each time, and a whole stream chat is one guest.
- *Use.* From about 3 responses with enough weight on, her prompt gets at most 3 emotes that land in this kind of moment and 2 to rest, under 400 characters. What she did in her last 3 replies is left out. A gesture that code picks for a line is swapped when it falls flat, except every fourth time, so that it can recover.
- *Learning* (`src/evolve/emotes.rs`). Only plain remarks of the confirmed owner count here, at least 3 and three quarters of them agreeing, and none from comforting. Code writes one rule for `skills/01-embodiment.md` out of its own words. It is tried on invented lines and the golden turns, and always waits for the owner, also with `auto_apply`. Remarks on kinds of made-up moves go to the motion run as counted sentences.
- *Under 18.* While someone under 18 is around nothing is noticed, stored, used or learned, and the 4 hours before they said so are deleted. The brain now also listens for an age in words that she does not answer, such as chat while she is busy.
- *Page.* The tab Emotes on `/learning` shows what lands and how sure she is. A button there starts over; rules that the owner approved stay until they are undone.

## 7. Voice

`TtsEngine` is the slot for a voice. `ElevenLabsTts` is the real one and `FakeTts` is silent (`backend = "dry-run"`).

- Each line is streamed from ElevenLabs as raw sound with the time of every letter, and played with `pw-play`. The download runs ahead of the player, because the stage needs the sound early to move her body with it.
- `voice_id` is read from `config.toml` for every line, so the voice list works without a restart.
- When she is interrupted, the player is stopped and the letter times tell which words were really played. Only those are saved.
- Mouth shapes come from the letters and the loudness of the sound, in step with the player.
- `ttfa_ms` is the time from the start of a line to its first sound.
- Every line passes the check in `src/safety.rs` before and after the tags are converted. It always uses the built-in defaults; `[safety]` in the config has no effect at the moment.

For a local voice, write another `TtsEngine` and add its name in `from_config_with_routing` in `src/voice.rs`. The brain does not change.

## 8. Language models

All of them implement `Llm` in `src/llm.rs`. `<think>` blocks and code fences are removed from answers.

- **`api`** (`OpenAiCompat`): any server with `/chat/completions`. A model on this computer needs no key, any other needs one. A local server, or a model with `qwen4` in its name, gets the reasoning effort as `chat_template_kwargs`; other servers get `reasoning_effort`. Local servers also get a repeat penalty for replies, and a slot number. `extra_body` is added last.
- **`codex-cli`** (`CodexCli`): runs `codex exec` with the prompt. It is read-only, ignores the user's Codex settings, has web search and 15 tools switched off, and deletes its prompt files after each call.

`src/warm.rs` wakes a local model before it is unloaded, while she is in a call or a page is open. `src/usage.rs` counts every call.

`[[brains]]` models only work with `api`. See [Choosing the model](#choosing-the-model).

## 9. Body

### Avatar commands

`AvatarRig` (`src/avatar.rs`) takes commands for face, gaze, gestures, movement, chat box, parameters and trackers. It refuses everything when the avatar is off or the kill switch is on. Movement, chat box, parameters and trackers also need a trusted source, and the Thinker is not one. Stopping works even with the kill switch on. Every command becomes an `avatar_state` event. With `backend = "osc"` commands also go out as OSC; see [AVATAR.md](AVATAR.md).

### The stage

There are two ways to see her:

- `/avatar`, a plain page that is part of the program;
- `/stage`, the 3D stage from `theater/`. `scripts/build-stage.sh` builds it into `stage/`. That needs large files which are not in this repository. Without it `/stage` shows the plain page.

The stage listens to `/avatar/voice`. It gets her sound ahead of time, the look of the stage, and moves to play. [theater/README.md](../theater/README.md) covers how it is built and the small desktop app.

In a Mumble call, `src/video.rs` starts a hidden browser that draws the page behind `/stage` and sends its pictures to the call. Her camera is off when a call starts.

### New moves

A move can be ordered on the avatar page, or she wishes for one in a reply.

1. `src/moves.rs` asks the language model for key poses, with the motion skills that fit, and checks the answer.
2. Every open stage gets the poses, builds a `.vrma` file and measures it. The first good file wins. Without an open stage no move gets finished.
3. The file goes to `data/moves`, with a small JSON file next to it: poses, who asked, the version of the instructions, measurements, and how often it was shown and finished.

A move lasts 1.5 to 15 seconds. Of the moves she wished for herself, the newest 40 are kept.

`node theater/scripts/score-moves.mjs data/moves --table` measures saved moves without a browser.

## 10. Computer actions

Today they are only a dry run: `DryRunComputer` writes down what would happen.

| Tier | Actions | Allowed when |
|---|---|---|
| 0 | `emote` | The kill switch is off |
| 1 | `clock`, `active_window`, `recall` | `[computer] enabled` is on |
| 2 | `osc_param`, `obs_scene` | The source is trusted, bridges are allowed and the target is listed |
| 3 | `key_tap`, `type_text`, `mouse_click` | The source is trusted, input is allowed and the window is listed |
| 4 | `open_path`, `shell_note` | Never by itself. It asks for approval |

`Policy::evaluate` checks the kill switch first, then the switch in the config, then trust, then the tier. What the Thinker wants is never trusted. Every decision goes to `action_log`.

## 11. Calls

Nova is in one place at a time: this computer, Mumble or Discord. A call replaces the local microphone and speakers.

To join or leave, Nova replaces herself with a fresh start of the program, with sound routed through a helper: `scripts/mumble/` in Python or `scripts/discord/` in Node. In a call every voice is a guest, voice recognition is off, and the server says who talks. After a dropped Mumble call she goes back by herself (`src/rejoin.rs`). See [MUMBLE.md](MUMBLE.md) and [DISCORD.md](DISCORD.md).

## 12. Pages

`src/ui.rs` serves everything on `127.0.0.1`. The pages are compiled into the program, except the 3D stage, which is read from its folder. All routes are in [HTTP.md](HTTP.md).

- **Nova Studio** (`/studio/`) is a React app in `studio/` with the views Conversation, Performance, Avatar and Console. Console shows the console in a frame. After a change run `npm ci && npm run build` in `studio/` and commit `src/ui/studio/`.
- **The console** (`/`) is `src/ui/index.html`.
- **Memory** and **Learning** share `nova.css`, which follows the Studio's look.
- `nav.js` holds the links between pages, also for the Studio. `feed.js` shares one live connection between tabs. `history.js` joins saved and live messages in the console and the Studio.

`listen` opens the console in a Chromium window. `--no-window` only serves the pages. `--native` opens the desktop window instead; see [NATIVE_MONITOR.md](NATIVE_MONITOR.md).

## 13. Rules that must hold

- **Loopback only.** The pages listen on `127.0.0.1`. There is no login.
- **`x-vtuber: 1` on every `POST`.** Other websites cannot send it. Every route also checks the `Host` of a request, so a website that points its own name at `127.0.0.1` is refused.
- **Keys only from the environment**, never in `config.toml` or a log.
- **Trust.** Callers, chat and text from files are never trusted. They cannot start computer actions above tier 1, move the avatar around or change the persona.
- **Under 18.** When someone says they are, flirting stops for 4 hours, and nothing is learned or noticed about emotes, moves and facts. This is a prompt and word matching, not an age check.
- **The owner decides.** Nothing that she learns about skills or moves counts before it is approved, and it can be undone. `auto_apply` is the one exception, only for the command `evolve run`.
- **Private data stays out of git**: `data/`, `runs/`, `models/` and `*.db`.

## 14. Build, test and run

```sh
# Build. Whisper uses the graphics card through Vulkan; --no-default-features is for the processor only
cargo build --release --locked

# All tests. One at a time: two Vulkan contexts at once crash the AMD driver
cargo test --release --locked -- --test-threads=1

# Nova, without opening a window
cargo run --release --locked --bin listen -- --no-window

# Type to her
cargo run --release --locked --bin chat -- --idle "hi" "what are you building?"

# The demo without models
cargo run --release --locked --bin harness -- --demo

# Try VAD settings on a recorded session
cargo run --release --locked --bin replay -- runs/<session>/session.wav --end-ms 500,700,1000 --end-prob 0.2,0.35

# Compare Whisper models, and louder or quieter clips
cargo run --release --locked --bin bench -- --file speech.wav --models tiny.en,small.en --threads 4,8
cargo run --release --locked --bin probe -- runs/<session>/*.wav --gains 1,2,4,8

# Learn from past sessions, then show, approve, reject or undo <id>
cargo run --release --locked --bin evolve -- friction runs
cargo run --release --locked --bin evolve -- run runs --limit 3
cargo run --release --locked --bin evolve -- list
```

The container image: [CONTAINER.md](CONTAINER.md).

## 15. Open work

- **Echo cancelling** (`vt-lv0.3`): `scripts/setup-aec.sh` loads PipeWire's echo canceller by hand. A fallback inside Nova is not built.
- **Live chat from TikTok** (`vt-wtg`): the review queue and its routes exist and are off by default. Reading the chat and a page for the queue are missing. See [the proposal](../.internal/proposals/2026-12-14-tiktok-live-review.md).
- **Later**: a local voice, Twitch chat, real computer actions in a sandbox.
- **On hold, ask the owner first** (`vt-9ah.6`): using `StimulusQueue` in the brain.

Early design papers, partly out of date: [whole system](../.internal/specs/2026-12-12-ai-vtuber-design.md), [conversation](../.internal/specs/2026-12-13-conversation-layer-design.md), [memory](../.internal/specs/2026-12-13-brain-memory-design.md), [Thinker and Speaker](../.internal/specs/2026-12-13-thinker-speaker-design.md), [computer and avatar](../.internal/specs/2026-12-14-cognitive-computer-harness-design.md), [voice proposal](../.internal/proposals/2026-12-14-voice-conversation-proposal.md).
