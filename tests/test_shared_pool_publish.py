"""Offline checks for atomic, retryable publication of broker files."""

import os
from pathlib import Path
import subprocess
import tempfile
import unittest

PUBLISHER = Path(__file__).resolve().parents[1] / "packaging/linux/shared-pool-publish.sh"


class SharedPoolPublish(unittest.TestCase):
    def test_retry_and_refuse_unexpected_content(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            source, target = root / "source", root / "target"
            source.write_text("verified helper\n")
            script = r'''
source "$PUBLISHER"
stat() { command stat "$@" | sed 's/^[0-9]*:[0-9]*:/0:0:/'; }
created=()
publish_owned_file "$SOURCE" "$TARGET" 755 || exit 1
[[ ${#created[@]} == 1 ]] || exit 2
created=()
publish_owned_file "$SOURCE" "$TARGET" 755 || exit 3
[[ ${#created[@]} == 0 ]] || exit 4
printf 'different\n' > "$SOURCE"
if publish_owned_file "$SOURCE" "$TARGET" 755; then exit 5; fi
[[ $(cat "$TARGET") == 'verified helper' ]] || exit 6
'''
            result = subprocess.run(
                ["bash", "-c", script], check=False, text=True, capture_output=True,
                env={**os.environ, "PUBLISHER": str(PUBLISHER), "SOURCE": str(source), "TARGET": str(target)},
            )
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertEqual(list(root.glob("*.staged.*")), [])


if __name__ == "__main__":
    unittest.main()
