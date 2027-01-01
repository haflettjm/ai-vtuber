/** Her line without the voice cues: "[giggles] Fine." is spoken with a giggle and reads "Fine." */
export const withoutCues = (text: unknown): string =>
  String(text ?? '').replace(/\[[\w -]{1,24}\]|<[\w -]{1,24}>/g, ' ').replace(/\s+([,.!?])/g, '$1').replace(/\s+/g, ' ').trim();
