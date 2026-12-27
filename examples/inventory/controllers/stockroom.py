"""Python implementation of Stockroom's controller matching `src/controller.rs`."""

from __future__ import annotations

import argparse
import os
import sys
from pathlib import Path

# Support an isolated bundle with the SDK beside the controller.
_HERE = Path(__file__).resolve().parent
if (_HERE / "byard" / "__init__.py").is_file():
    sys.path.insert(0, str(_HERE))
elif len(_HERE.parents) > 2:
    _SDK_ROOT = _HERE.parents[2] / "sdks" / "python"
    if (_SDK_ROOT / "byard" / "__init__.py").is_file():
        sys.path.insert(0, str(_SDK_ROOT))

import byard

EXPORT_FILE = "stockroom-products.csv"


@byard.record
class Row:
    id: int
    sku: str
    name: str
    category: str
    qty: int
    min: int
    price: float
    location: str | None
    updated: str


@byard.record
class Exported:
    path: str
    rows: int


class NoFolder(byard.Error):
    """cannot create the folder: {why}"""

    kind = "no_folder"
    why: str


class NotWritten(byard.Error):
    """cannot write the file: {why}"""

    kind = "not_written"
    why: str


def _csv_field(text: str) -> str:
    if any(ch in text for ch in (",", '"', "\n")):
        return '"' + text.replace('"', '""') + '"'
    return text


def _to_csv(rows: list[Row]) -> str:
    out = ["id,sku,name,category,qty,min,price,location,updated"]
    for r in rows:
        out.append(
            ",".join(
                [
                    str(r.id),
                    _csv_field(r.sku),
                    _csv_field(r.name),
                    _csv_field(r.category),
                    str(r.qty),
                    str(r.min),
                    f"{r.price:.2f}",
                    _csv_field(r.location if r.location is not None else ""),
                    _csv_field(r.updated),
                ]
            )
        )
    return "\n".join(out) + "\n"


@byard.controller
class Stockroom:
    def __init__(self, out_dir: Path) -> None:
        self._dir = out_dir

    @byard.method(errors=(NoFolder, NotWritten))
    def export_csv(self, rows: list[Row]) -> Exported:
        try:
            self._dir.mkdir(parents=True, exist_ok=True)
        except OSError as exc:
            raise NoFolder(why=str(exc)) from exc
        path = self._dir / EXPORT_FILE
        try:
            # As bytes, so that a line ends the same in every system.
            path.write_bytes(_to_csv(rows).encode())
        except OSError as exc:
            raise NotWritten(why=str(exc)) from exc
        return Exported(path=str(path), rows=len(rows))


def main() -> None:
    parser = argparse.ArgumentParser(description="Stockroom Python controller")
    parser.add_argument("--dir", dest="out_dir", default=os.getcwd())
    args = parser.parse_args()
    byard.serve(Stockroom(Path(args.out_dir)))


if __name__ == "__main__":
    main()
