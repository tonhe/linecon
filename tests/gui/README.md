# Real window checks

These run the actual program in a virtual desktop, with real mouse and keyboard input, an X server, a window
manager and software OpenGL, against the device lab. They catch what headless tests cannot: drawing, focus, the
clipboard and things laid out where nobody can see them.

    # Bring up the lab first: see tests/lab/README.md.
    mkdir -p /tmp/gui-shots
    tests/gui/run.sh target/debug/linecon /tmp/gui-shots

Each step prints PASS or FAIL and saves screenshots. Look at the screenshots too: passing means the flow works,
not that it looks right. Text is read with OCR, which misreads some characters, so checks match loosely.
Each picture is read at five black and white cut-offs. Text counts as shown when any of them reads it, and as gone
only when none of them does.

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

## Timing several windows on a real GPU, by hand

`measure.sh` paints with software OpenGL, so it cannot say whether a real GPU keeps up. This check does, on any
Windows, macOS or Linux machine with a GPU. It takes about ten minutes and needs Python 3.

1. Start the servers in a terminal and leave it open: `python3 tests/gui/busy_servers.py`. Port 7700 only
   echoes; 7701 to 7705 echo and print a line every 5 ms. Enter in that terminal pauses or resumes them.
2. Start linecon with frame stats written to a file:
   - macOS and Linux: `LINECON_FRAME_STATS=$HOME/frames.txt linecon`
   - Windows PowerShell: `$env:LINECON_FRAME_STATS="$HOME\frames.txt"; linecon`
3. Quick connect to `raw://127.0.0.1:7700`. Type steadily for ten seconds. This is the baseline.
4. Quick connect to `raw://127.0.0.1:7701`, then right-click its tab and pick Move tab to new window. Do the same
   for 7702 to 7705. Arrange the six windows so all of them can be seen, with the 7700 one in front.
5. Click in the 7700 window and type steadily for ten seconds while the other five scroll.
6. Press Enter in the server terminal to pause the streams, and type for ten seconds again.
7. Open About in the 7700 window and note the renderer line.

Record, for the release notes or the PR that asked for it:

- the OS, the GPU and the renderer line from About
- from `frames.txt`, the frames a second and ms to build each during steps 3, 5 and 6 (a line is written for each
  second the window draws, in order)
- whether typing in step 5 felt any slower than in step 3

It passes if typing in step 5 looks as quick as in step 3. For a number rather than a feeling, film the keyboard
and the screen together in slow motion (240 frames a second on most phones) and count the video frames from a key
going down to its letter appearing, ten presses in each of steps 3 and 5. Each video frame is about 4 ms.
