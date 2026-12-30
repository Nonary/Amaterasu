import sys
from pathlib import Path


def edit(source, rel, pat, rep):
    path = source / "sdk/modules/host" / rel
    buf = path.read_text()
    assert buf.count(pat) == 1 and rep not in buf
    path.write_text(buf.replace(pat, rep))


def prepare(source):
    edit(
        source,
        "encode/src/ffmpeg/backend.rs",
        "let gop = match self {",
        """let gop = match self {
            Self::Software if config.codec == Codec::H264 && !config.intra_refresh => 30,""",
    )
    edit(
        source,
        "input/src/host.rs",
        "    (0x60, 98, 82),",
        """    (0x5d, 101, 127), // VK_APPS / APPLICATION / COMPOSE
    (0x60, 98, 82),""",
    )


if __name__ == "__main__":
    prepare(Path(sys.argv[1]))
