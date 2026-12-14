# VAD replay tuning (beads vt-cpj, vt-kqz)

Date: 2026-12-14. Tool: `target/release/replay` (old binary; it rejected the current `config.toml` because of the new `speaking_*` keys, so a copy of the config without them was used: `/tmp/vad-replay/config.toml`). Raw outputs are in `/tmp/vad-replay/`.

## Sessions used

| Session | Used part | Duration | Notes |
|---|---|---|---|
| 20261213-173332 | t 70 s to 300 s | 230 s | Real mic speech (live 35 utterances). The only session with a trustworthy reference. |
| 20261213-190417 | whole file (header repaired in /tmp) | 241 s | Killed by SIGTERM, header sizes were 0, so a repaired copy was made in /tmp. Only 4 real utterances, the rest is near silence. |
| 20261213-181822 | t 1850 s to 2090 s | 240 s | Killed by SIGTERM, repaired and sliced. TV or video audio at low level (level_max about 0.01 to 0.02), many short lines. |

Originals were never modified. 20261213-174151 is also unfinalized but was not needed.

Whole-file runs of 173332 (481 s) were useless: Whisper's reference looped ("I'm going to be a cartoon face..." repeated) after about 300 s, so every setting showed 49% missing. Kept as `s173332_full_degenerate_ref.txt`. That is why slices were used.

## Reliability of the references

Only the 173332 slice has a sound reference (330 words, matches the live transcript). The 190417 and 181822 references are hallucinated loops ("Why is he fucking with this guy" x many, "What do you think they're going to do" x many) from quiet audio, so their missing percentages (98% and 63%) are meaningless. For those two sessions only the utterance counts are usable, and only as a rough sign of how often speech is split.

## Results (mean over end_prob 0.25/0.35 and tail_keep 250/350)

| end_ms | utts 173332 slice | utts 190417 | utts 181822 slice | missing % 173332 | extra words 173332 |
|---|---|---|---|---|---|
| 350 | 47.5 | 5.5 | 39.0 | 4.5 | 10.2 |
| 450 | 38.0 | 5.0 | 35.5 | 4.0 | 9.8 |
| 550 | 32.5 | 4.5 | 33.0 | 4.0 | 8.0 |
| 700 (current) | 30.0 | 4.0 | 28.0 | 3.8 | 5.5 |
| 900 | 20.0 | 4.0 | 22.0 | 3.0 | 5.2 |

Full per-setting table for the valid session (173332 slice, 330 reference words):

| end_ms | end_prob | tail_keep | utts | missing words | missing % | extra |
|---|---|---|---|---|---|---|
| 350 | 0.25 | 250 | 45 | 13 | 4% | 10 |
| 350 | 0.25 | 350 | 45 | 14 | 4% | 9 |
| 350 | 0.35 | 250 | 50 | 15 | 5% | 11 |
| 350 | 0.35 | 350 | 50 | 15 | 5% | 11 |
| 450 | 0.25 | 250 | 36 | 13 | 4% | 8 |
| 450 | 0.25 | 350 | 36 | 12 | 4% | 9 |
| 450 | 0.35 | 250 | 40 | 14 | 4% | 12 |
| 450 | 0.35 | 350 | 40 | 13 | 4% | 10 |
| 550 | 0.25 | 250 | 31 | 12 | 4% | 9 |
| 550 | 0.25 | 350 | 31 | 12 | 4% | 8 |
| 550 | 0.35 | 250 | 34 | 18 | 5% | 8 |
| 550 | 0.35 | 350 | 34 | 11 | 3% | 7 |
| 700 | 0.25 | 250 | 30 | 11 | 3% | 5 |
| 700 | 0.25 | 350 | 30 | 12 | 4% | 6 |
| 700 | 0.35 | 250 | 30 | 12 | 4% | 5 |
| 700 | 0.35 | 350 | 30 | 12 | 4% | 6 |
| 900 | 0.25 | 250 | 20 | 11 | 3% | 5 |
| 900 | 0.25 | 350 | 20 | 11 | 3% | 6 |
| 900 | 0.35 | 250 | 20 | 11 | 3% | 5 |
| 900 | 0.35 | 350 | 20 | 11 | 3% | 5 |

## What the numbers say

- Utterance count falls steadily with end_ms: 47 at 350 ms, 30 at 700 ms, 20 at 900 ms on the good slice (live ran 700 ms). Fewer utterances means fewer sentences cut at pauses (vt-cpj).
- Missing words do not rise as end_ms grows (4 to 5% at 350 ms, 3% at 900 ms), so longer end_ms costs no words. The missing words are almost all fillers and quiet words ("um", "uh", "just", "all", "cause", "try val"), the same list at every setting. They are Whisper variance between a long-context reference and short clips, not boundary losses. Words lost at pauses (the vt-cpj complaint) do not show up in this metric.
- end_prob 0.25 versus 0.35 and tail_keep 250 versus 350: differences of 1 to 5 utterances and 0 to 3 words, with no consistent direction. They are noise at this sample size. Leave them.
- The 20 to 30 utterance drop between 700 and 900 ms is partly real sentence merging and partly separate remarks merging into one. The replay tool cannot tell which, because the metric only counts utterances. Reading the verbose output for 173332 would be needed to separate them.

## Latency trade off

Every 100 ms of end_ms is added to every turn. Target is about 2 s from end of speech to first audio. 900 ms adds 200 ms over today's 700 ms. 550 ms would save 150 ms but gives about 8% more utterances (32.5 vs 30.0) and more splits. The data supports "900 ms splits less and loses nothing", not a precise optimum: 800 ms was not measured.

## Noise discard (min_speech_frames = 4, vt-kqz)

From the jsonl logs: only session 181822 has discards, 7 of 401 voice_start events (1.7%), all with 3 confident frames and 0.51 to 0.80 s of audio. The other sessions (173332, 174151, 190417 and others) had zero discards and no noise utterances reaching Whisper.

- Smallest kept utterances in real mic speech are 0.54 to 0.83 s ("Peace.", "Right.", "No.", "Down.", "Yeah.", "Mm-hmm.", "Sure."). With 300 ms pre-roll and 250 ms tail, about 0.55 s of clip is padding, so these clips contain roughly 4 to 9 speech frames. The discards (3 frames, 0.51 to 0.58 s) are shorter than every kept real word, so 4 frames sits right at the border between a clipped one-syllable word and noise.
- In 181822 (TV audio) the kept short clips are often Whisper hallucinations on background ("Thank you.", "Amen.", "... ..."), so discarding more there would be correct, not harmful.
- Not measurable here: whether the 7 discards were real words. Discarded clips are not saved to disk, and `replay` does not sweep min_speech_frames. To measure it, `replay` would need a `--min-speech-frames` list, plus a saved clip for each discard (or the timestamps of the discards to slice from session.wav and transcribe). The discard timestamps (t = 956, 1330, 1559, 1923, 1953, 1974, 2467 s in 181822) could be listened to by hand.
- Verdict: no evidence that min_speech_frames = 4 loses real words, and no evidence it should be raised. Keep 4. Do not lower it, because that only lets in clips that the data shows are mostly noise.

## Recommended [vad] block

```toml
[vad]
start_prob = 0.5
end_prob = 0.35
start_frames = 3
end_ms = 900          # tested: 20 utterances vs 30 at 700 on a 4 minute talk, no extra missing words; +200 ms per turn
preroll_ms = 300
max_utterance_s = 30
tail_keep_ms = 250
min_speech_frames = 4
```

Confidence: low to medium. One session with a valid reference, one speaker, one noise condition. If +200 ms hurts the 2 s budget, 700 ms is also fine for word loss; the cost is only more split sentences. A Smart Turn model later would replace most of this end_ms wait, so 900 ms is a stopgap.

## What could not be measured

- Real sentence splitting at 0.7 s pauses (utt-008/009/010 of vt-cpj): the metric counts utterances, not wrongly split ones. Needs a reference sentence boundary check.
- Missing words at pauses specifically, since fillers dominate the missing list.
- Anything at 800 ms.
- Sessions with a reliable reference beyond one 4 minute slice (long references collapse into loops after about 300 s, quiet audio loops from the start).
- The min_speech_frames sweep (see above).
