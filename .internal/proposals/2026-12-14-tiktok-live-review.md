# Nova’s private TikTok LIVE review dashboard

Design proposal, December 14, 2026. Beads tracks production work in `vt-wtg` (P1). The tested prototype is `vt-ejq` (closed), saved in OpenDesign under **Nova monitor → live-review.html**. It uses simulated events and playback. Review labels in the demo last only until the tab closes unless exported.

## During a stream

Keep the review dashboard private and capture only the avatar output for broadcast. Let routine interactions through, flag ambiguous or risky ones, and sample ordinary replies to catch confident mistakes. Preserve blocked actions as blocked. A review must never override policy.

- **Stream activity** shows the original comment, gift or voice transcript alongside Nova’s response. Selecting an event opens its evidence in the right panel. Keep the Mind tab beside Review.
- **Review queue** shows the backlog and oldest wait. Prioritize risk and age. Let the operator edit, approve once or skip a held draft. Recheck policy and relevance before release. Never auto-send on timeout.
- **Hold replies** pauses future output. **Interrupt** stops current playback. **Mute mic** controls input independently.
- **Review log** preserves the original evidence, the operator’s corrections and what ultimately happened. Keep drafts, dispatched scripts, confirmed playback and interruptions distinct.

## Example to replay

Compare “ugh my boss yelled at me again” with “I died to that boss ten times.” In the demo, the first comment scores 0.69 for comfort against a 0.72 cutoff. That is similarity, not a probability. Mark the expected intent as support and the draft as wrong tone. A suitable correction is “That sounds rough. Want to talk about it?” Check that the second example still routes to gaming. See `vt-9ah.4` for skill calibration.

## After a stream

Link the source, transcript, candidate scores, selected skill, memory references, policy result, reply and outcome by stable IDs. Mark missing evidence explicitly. Rate transcription, intent, routing, policy and response quality separately. Corrections should never silently change live memory or train the model.

Replay reviewed cases against candidate configurations with speech, posting, computer actions and live memory writes disabled. Compare per-class precision and recall, confused categories, missed turns, interruptions, latency and human ratings. Report flagged and randomly sampled cases separately so the review queue does not skew the overall picture.

## Autonomous preview

OpenDesign’s active Nova monitor tab is now `autonomous-live.html` (vt-xly). The scripted demo processes routine chat while an exception is held separately. Holding replies pauses dispatch, interrupting stops only the active turn, and stale items expire without speaking. Its example timeouts and keyword rules are prototype choices. Production criteria remain in vt-wtg.

## VR movement preview

OpenDesign artifact `vr-motion.html` (vt-9ab) puts Avatar and Bones tabs on the same viewport. The Rust listener embeds the same read-only motion viewer in its sidebar. Select Commands for live intent or a labeled sample to inspect the animation locally. The sample selector, viewing angle and animation pause never issue VR commands.

The diagram estimates motion from allowed `avatar_state.cmd` events. Known gesture names are wave, nod, bow, point, walk and idle. Numbered trackers are unassigned points, with the raw position and rotation of the latest tracker command displayed. A dry run records intent, and an OSC send indicates transmission only. A verified pose would need incoming VR feedback and tracker calibration. Use a separate avatar-only output for streaming so review data stays private.
