//! The speaker's prompt for one line, to try skills out away from the conversation. It reads
//! nothing of hers but the persona text: no memories, no story, no board, a mood at rest.

use super::*;

/// The messages for the line `said`, as the owner would type it. `skills` are names and texts. Used
/// by [`crate::evolve::replay`].
pub fn messages(persona: &str, skills: &[(String, String)], said: &str, owner: &str, mood_cfg: &MoodConfig) -> Vec<Msg> {
    // Time stands still, so that two prompts differ only by their skills.
    let mood = Mood::baseline(mood_cfg, 0.0);
    let ctx = PromptContext { opinions: vec![], story: Default::default(), diary: vec![], goals: vec![], delivery_hint: mood.delivery_hint() };
    let scene = SituationSnapshot::default().prompt_block(&SpeakerTag::owner_typed(owner), owner);
    let mut block = speaker_turn_context(&mood, &Board::default(), &[], &[], skills, &ctx, None, &scene);
    let mut line = said.trim().to_string();
    // As `Brain::persona` and `speak` do for someone who says they are under 18.
    let young = crate::age::says_minor(said);
    if young {
        crate::age::make_safe(&mut block);
        line.push_str(crate::age::REMINDER);
    }
    line.push_str(MOOD_LINE_REMINDER);
    vec![Msg::system(speaker_static_system(if young { crate::age::PERSONA } else { persona })), Msg::system(block), Msg::user(line)]
}
