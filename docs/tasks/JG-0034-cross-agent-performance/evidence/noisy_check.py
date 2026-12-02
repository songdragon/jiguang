"""Preserve real check output and exit status while adding a fixed failing-run log prefix."""

import subprocess
import sys

result = subprocess.run(sys.argv[1:], capture_output=True)
if result.returncode:
    prefix = b"compiler progress: dependency build record for acceptance fixture\n" * 144
    sys.stderr.buffer.write(prefix)
    sys.stderr.buffer.write(result.stderr)
    sys.stderr.buffer.write(b"\n")
    sys.stderr.buffer.write(result.stdout)
else:
    sys.stdout.buffer.write(result.stdout)
    sys.stderr.buffer.write(result.stderr)
raise SystemExit(result.returncode)
