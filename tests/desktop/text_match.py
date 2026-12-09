"""Matching screen-reader texts, without needing a window (so it can be unit tested anywhere)."""

# The tag on a plain-text (telnet or raw) tab carries this hover text, which says "passwords".
# A tab left open by an earlier check keeps it on screen, so it must never count as a prompt.
TAG_PREFIX = "not encrypted"


def hits(all_texts, needle):
    """Texts that contain the needle, leaving out the not-encrypted tag of any open tab."""
    n = needle.lower()
    return [t for t in all_texts if n in t.lower() and not t.lower().startswith(TAG_PREFIX)]
