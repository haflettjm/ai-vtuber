# Nova

**An AI influencer for perverts. Sort of. It is a joke.**

Nova is an AI e-girl VTuber who hangs out in voice chat, flirts badly, argues about pizza, and has a 3D body she insists on using. The idea was simple and stupid: what if we built an AI influencer for the internet's most down-bad people, and then took the engineering far too seriously?

So here we are. She has long-term memory, a learning system, balance checks for her dance moves, and opinions about inverted controls. Nobody asked for this.

> **This is a very rough proof of concept.** Things break, settings change without warning, and some parts only work on the computer it was made on. It exists to see if the idea works, not to be relied on.
>
> **Please do not take this seriously.** It is a silly hobby project, not a product, not a startup, and not financial, romantic or life advice. She is a program. She will tell you so herself if you ask.

## What she does

- **Talks.** She listens on your microphone or in a Mumble call, works out who said what, and answers out loud. You can interrupt her. People do.
- **Has a personality.** Flirty, a bit vulgar, weirdly sincere about Hello Kitty. She picks a side in debates and can be argued out of it.
- **Remembers you.** Your job, your cat, the thing you said was happening on Friday. There is a page where you can read, fix or delete everything she knows.
- **Moves.** Describe a move and she makes up the animation: waves, spins, dramatic fainting. Twelve "motion skills" stop her from falling over.
- **Reads the room.** She notices when people laugh, when a gesture flops, and when she should shut up.
- **Learns, with a leash.** She can suggest changes to her own notes. Nothing she suggests takes effect until you approve it, and you can undo it.
- **Runs on the brain you pick.** Use a model on your own computer or any server that speaks the OpenAI API, and switch between them while she runs.

## What she does not do

- **No explicit content.** Innuendo, yes. Anything past that, she turns into a joke and moves on.
- **No flirting with minors.** If someone says or sounds like they are under 18, the flirting and dirty jokes stop, and she learns nothing from that talk. This is a prompt plus word matching, not a real age check.
- **No pretending to be human.**
- **No slurs, no hate, no harassing people.**

She is still a language model with a dirty sense of humour, so supervise her. Do not leave her alone with your stream, your boss or your mother.

## Under the hood

One Rust program, glued together with an event bus and poor judgement:

```
ears  ->  brain  ->  voice
              \->  body
              \->  memory
```

| Part | What it uses |
|---|---|
| Hearing | Silero VAD, Whisper, speaker recognition, a small laugh detector |
| Brain | Any OpenAI-compatible model, local or hosted |
| Voice | ElevenLabs |
| Memory | A local Turso database with embeddings |
| Body | VRM avatars in the browser, on a stage forked from Project XiaoChun |
| Calls | Mumble. Discord is experimental |
| Control room | Nova Studio, in your browser, on your computer only |

The long version is in [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md).

## Running her

Fair warning: this is built for one Linux desktop and one person's patience. Expect to fix things.

You need Linux with PipeWire, Docker or Podman, a chat model to talk to, and an ElevenLabs key if you want her to speak. Without the key she only types.

```sh
git clone https://github.com/haflettjm/ai-vtuber.git
cd ai-vtuber

mkdir -p models stage container-data container-runs assets/avatars
./scripts/fetch-models.sh     # speech models
./scripts/fetch-avatar.sh     # a free CC0 avatar

export ELEVENLABS_API_KEY=...
export NOVA_UID="$(id -u)" NOVA_GID="$(id -g)" NOVA_RUNTIME_DIR="$XDG_RUNTIME_DIR"
docker compose up --build nova
```

Set your model's address and name under `[llm]` in `config.toml`, then open <http://127.0.0.1:8765/studio/>.

Good to know:

- **The fancy 3D stage does not build from a fresh clone yet.** It needs large motion files that are not in this repo. The plain avatar page does not need them.
- **Her own avatars and outfits are not included.** They are not ours to hand out. Bring your own VRM file.
- **Keep it on your own machine.** The control page has no login, so do not put it on the internet.
- **Keys go in the environment, never in `config.toml`.**

More help: [containers and GPU](docs/CONTAINER.md), [Mumble](docs/MUMBLE.md), [Discord](docs/DISCORD.md), [avatars](docs/AVATAR.md).

## Making her yours

- Her personality is one text file: [persona/actor.md](persona/actor.md). Rewrite it and she becomes someone else.
- Her skills are short notes in [skills/](skills).
- Everything else is in `config.toml`, with comments.

## Privacy

Her memory and logs stay on your computer. Her words do not always: if you use a hosted model or ElevenLabs, they get the text they need to answer or speak. If you put her in a call, tell the people in it that she is an AI who listens and remembers.

## Credits

- The 3D stage is a fork of Project XiaoChun by FireTable, MIT licensed. See [theater/](theater).
- Notices for the other borrowed parts are in [licenses/](licenses).
- Everyone in the voice channel who kept telling her she was wrong.

There is no license for the rest of the code yet.
