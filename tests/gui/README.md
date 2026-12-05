# Real window checks

These run the actual program in a virtual desktop, with real mouse and keyboard input, an X server, a window
manager and software OpenGL, against the device lab. They catch what headless tests cannot: drawing, focus, the
clipboard and things laid out where nobody can see them.

    # Bring up the lab first: see tests/lab/README.md.
    mkdir -p /tmp/gui-shots
    tests/gui/run.sh target/debug/linecon /tmp/gui-shots

Each step prints PASS or FAIL and saves screenshots. Look at the screenshots too: passing means the flow works,
not that it looks right. Text is read with OCR, which misreads some characters, so checks match loosely.

Run these before tagging a release. They cover Linux only. macOS and Windows window behaviour still needs a person.

To run them on the path used by machines with no GPU, set `LINECON_RENDERER=cpu` for `tests/gui/run.sh`.

## Timing several windows

`tests/gui/measure.sh` needs no lab. It opens raw sessions to small servers inside the container, one quiet and
five that print without pause, moves the busy ones to their own windows, and prints how long a key press takes to
show with one window, with six, and with six once the output stops, plus how long each new window takes to appear.
It exits non-zero if a new window takes 0.5 s or more. Software OpenGL paints on the processor, so compare runs
with each other, not with a real GPU.

    mkdir -p /tmp/gui-times
    tests/gui/measure.sh target/debug/linecon /tmp/gui-times
