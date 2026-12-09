"""Reads `tasklist /FO CSV /NH` output."""


def parse_tasklist(text, program):
    """The pids of `program` in the output, by exact image name."""
    pids = set()
    for line in text.splitlines():
        cells = [c.strip('"') for c in line.strip().split('","')]
        if len(cells) > 1 and cells[0].lower() == program.lower() and cells[1].isdigit():
            pids.add(int(cells[1]))
    return pids
