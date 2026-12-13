"""Generate byte-inversion inputs of several sizes and compressibilities.

Usage (from this directory): python3 generate_inputs.py 64k 1m 16m

For each size this writes build/<kind>-<size>.bin and the expected one-pass
output build/<kind>-<size>-inverted.bin, for kind in random (~1x gzip),
text (~3x) and zeros (~1000x). Output is reproducible for a given size.
"""

import random
import sys
from pathlib import Path

WORDS = """the of and to in is that for it as was with be by on not he this are
or his from at which but have an they you were her she there would their we
him been has when who will more no if out so said what up its about into than
them can only other new some could time these two may then do first any my now
such like our over man me even most made after also did many before must
through back years where much your way well down should because each just those
people how too little state good very make world still own see men work long
get here between both life being under never day same another know while last
might us great old year off come since against go came right used take three
data value result provider broker module blob job task worker queue network
""".split()
UNITS = {"k": 1024, "m": 1024 ** 2}


def parse(size):
    return int(size[:-1]) * UNITS[size[-1]]


def inputs(size):
    rng = random.Random(42)
    text = " ".join(rng.choice(WORDS) for _ in range(size // 3 + 1))
    return {
        "random": rng.randbytes(size),
        "text": text.encode()[:size],
        "zeros": bytes(size),
    }


def main(sizes):
    directory = Path(__file__).resolve().parent / "build"
    directory.mkdir(exist_ok=True)
    inversion = bytes(255 - byte for byte in range(256))
    for label in sizes:
        size = parse(label.lower())
        for kind, data in inputs(size).items():
            assert len(data) == size
            (directory / f"{kind}-{label}.bin").write_bytes(data)
            (directory / f"{kind}-{label}-inverted.bin").write_bytes(
                data.translate(inversion),
            )
            print(f"build/{kind}-{label}.bin ({size} bytes)")


if __name__ == "__main__":
    if len(sys.argv) < 2 or any(
        not (arg[:-1].isdigit() and arg[-1].lower() in UNITS)
        for arg in sys.argv[1:]
    ):
        sys.exit("usage: generate_inputs.py SIZE... (e.g. 64k 1m 16m)")
    main(sys.argv[1:])
