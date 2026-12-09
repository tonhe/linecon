"""Reads `ps -axo pid=,command=` output."""


def parse_ps(text, program):
    """The pids of processes running the file at `program`, by its exact path.

    The command may carry arguments after the path; a longer path that merely starts the same
    way (another program, or a file in a folder of that name) is not a match.
    """
    pids = set()
    for line in text.splitlines():
        parts = line.split(None, 2)
        if len(parts) < 2 or not parts[0].isdigit():
            continue
        if parts[1] == program:
            pids.add(int(parts[0]))
    return pids
