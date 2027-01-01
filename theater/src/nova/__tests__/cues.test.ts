import { expect, it } from 'vitest';
import { withoutCues } from '../cues';

it('leaves voice cues out of the subtitle and keeps everything else', () => {
  expect(withoutCues('[scoffs] Two syllables, genius.')).toBe('Two syllables, genius.');
  expect(withoutCues('Fine [laughs softly], you win <sigh>.')).toBe('Fine, you win.');
  expect(withoutCues('[giggles]')).toBe('');
  expect(withoutCues('3 < 5 and "ok"')).toBe('3 < 5 and "ok"');
  expect(withoutCues(undefined)).toBe('');
});
