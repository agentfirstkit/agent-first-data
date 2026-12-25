/**
 * Which names redaction acts on: those whose last word is `secret` or `url`.
 *
 * A name is a sequence of words, and snake_case, SCREAMING_SNAKE_CASE,
 * kebab-case and camelCase are spellings of the same sequence.
 */

/**
 * The last word of a name. Null when the name is a single word.
 *
 * `_` and `-` always separate. In camelCase a capital starts a word:
 * - after a lowercase letter, digit or non-ASCII character, when the word has
 *   a second character, so the final capital of `SaaS` is not a word;
 * - after another capital, when two lowercase letters follow, so `APIKey`
 *   splits while the plural `GPUs` stays whole.
 */
function lastWord(name: string): string | null {
  for (let i = name.length - 1; i >= 0; i--) {
    const char = name[i];
    if (char === "_" || char === "-") return name.slice(i + 1);
    if (i === 0 || !/[A-Z]/.test(char)) continue;
    const next = name.slice(i + 1, i + 3);
    const startsWord = /[A-Z]/.test(name[i - 1])
      ? /^[a-z]{2}$/.test(next)
      : /[a-z0-9\u0080-\uffff]/.test(name[i - 1]) && /^[A-Za-z0-9]/.test(next);
    if (startsWord) return name.slice(i);
  }
  return null;
}

/**
 * The suffix that ends `name`, if redaction acts on it.
 *
 * A name that starts with `-` spells a command-line option, as the keys of help
 * notes do. It is not a field name and has no suffix.
 */
export function classify(name: string): "_secret" | "_url" | null {
  if (name.startsWith("-")) return null;
  // Unicode case mapping can turn another letter into an ASCII one.
  const word = lastWord(name)?.replace(/[A-Z]/g, (c) => c.toLowerCase());
  if (word === "secret") return "_secret";
  return word === "url" ? "_url" : null;
}
