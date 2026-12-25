"""Which names mark a value as sensitive: ones ending in ``secret`` or ``url``.

This is the only place a name is matched. A name is a sequence of words, and
snake_case, SCREAMING_SNAKE_CASE, kebab-case and camelCase are spellings of the
same sequence. The suffix is the last word.
"""

from __future__ import annotations

import re

# `_` and `-` always separate words. In camelCase a capital starts a word after
# a lowercase letter, digit or non-ASCII character when the word has a second
# character, so the final capital of `SaaS` is not a word; after another
# capital it needs two lowercase letters, so `APIKey` splits and the plural
# `GPUs` stays whole.
_WORD_START = re.compile(
    r"[_-]"
    r"|(?<=[a-z0-9\u0080-\U0010ffff])(?=[A-Z][A-Za-z0-9])"
    r"|(?<=[A-Z])(?=[A-Z][a-z][a-z])"
)


def _ends_in(name: str, word: str) -> bool:
    """Whether ``word`` is the suffix of ``name``.

    A name of one word has no suffix, and a name that starts with ``-`` spells
    a command-line option, as the keys of help notes do, not a field.
    """
    if name.startswith("-"):
        return False
    starts = list(_WORD_START.finditer(name))
    if not starts:
        return False
    last = name[starts[-1].end() :]
    # Unicode case mapping can turn another letter into an ASCII one.
    return last.isascii() and last.lower() == word


def is_secret_name(name: str) -> bool:
    return _ends_in(name, "secret")


def is_url_name(name: str) -> bool:
    return _ends_in(name, "url")
