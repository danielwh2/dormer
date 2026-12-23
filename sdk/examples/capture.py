"""Run with PYTHONPATH=python python3 examples/capture.py URL OUTPUT.png."""
from pathlib import Path
import sys
from blood_native_kit import Session


def main():
    if len(sys.argv) != 3:
        raise SystemExit('Expected URL and a fresh PNG output path')
    with Session() as kit, kit.open(sys.argv[1], width=800, height=450) as tab:
        output = Path(sys.argv[2]).resolve()
        tab.call('preview_capture', output=str(output))
        print(kit.call('media_probe', path=str(output)))


if __name__ == '__main__':
    main()
