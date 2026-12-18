#!/usr/bin/env python3
"""Builds the deterministic ACTYP01 binary pack from FAA Order JO 7360.1 PDF + Notices."""

from __future__ import annotations

import argparse
import hashlib
import re
import struct
import sys
import tomllib
import urllib.request
from pathlib import Path

DEFAULT_VLINES_A = [72.0, 112.5, 157.5, 193.5, 240.6, 265.5, 288.6, 323.3, 540.1]
DEFAULT_VLINES_D = [72.0, 198.0, 535.6]

MAGIC = b"ACTYP01\0"
VERSION = 1

CLASS_MAP = {
    "Fixed-wing": 0,
    "@Fixed-wing": 1,
    "$Fixed-wing": 2,
    "Helicopter": 3,
    "Gyroplane": 4,
    "Powered-lift": 5,
    "": 6,
}

ENGINE_MAP = {
    "P": 0,
    "T": 1,
    "J": 2,
    "E": 3,
    "R": 4,
    "": 5,
}

FAA_WEIGHT_MAP = {
    "S": 0,
    "S+": 1,
    "L": 2,
    "H": 3,
    "J": 4,
    "": 5,
}

WTC_MAP = {
    "Light": 0,
    "Light/Medium": 1,
    "Medium": 2,
    "Medium/Heavy": 3,
    "Heavy": 4,
    "Super": 5,
    "": 6,
}

WTC_NAMES = {v: k for k, v in WTC_MAP.items()}

SRS_ROMAN = {"": 0, "I": 1, "II": 2, "III": 3, "TBD": 0}


def cluster_coords(xs: list[float], tol: float = 2.0) -> list[float]:
    if not xs:
        return []
    xs = sorted(xs)
    out = [xs[0]]
    for x in xs[1:]:
        if x - out[-1] > tol:
            out.append(x)
    return out


def detect_appendix_ranges(pdf) -> tuple[tuple[int, int], tuple[int, int]]:
    ranges: dict[str, list[int]] = {}
    for idx, page in enumerate(pdf.pages):
        if idx < 5:
            continue
        top_text = page.crop((0, 0, page.width, 95)).extract_text() or ""
        for key in ("Appendix A", "Appendix B", "Appendix C", "Appendix D"):
            if key in top_text:
                if key not in ranges:
                    ranges[key] = [idx, idx + 1]
                else:
                    ranges[key][1] = idx + 1
                break
    if "Appendix A" not in ranges or "Appendix D" not in ranges:
        raise RuntimeError(f"Failed to locate Appendix A/D page ranges: {ranges}")
    return (ranges["Appendix A"][0], ranges["Appendix A"][1]), (
        ranges["Appendix D"][0],
        ranges["Appendix D"][1],
    )


def detect_vlines(page, min_cols: int, fallback: list[float]) -> list[float]:
    if not page.lines:
        return fallback
    # Find the highest-segment horizontal border line on the page.
    by_y: dict[float, list[float]] = {}
    for line in page.lines:
        y = round(line["top"], 1)
        by_y.setdefault(y, []).extend((round(line["x0"], 1), round(line["x1"], 1)))
    for y, xs in sorted(by_y.items()):
        cols = cluster_coords(xs, tol=2.0)
        if len(cols) >= min_cols:
            return cols
    return fallback


def table_settings_with_bottom_guard(page, vlines: list[float]) -> dict:
    h_ys = sorted({round(line["top"], 1) for line in page.lines})
    if h_ys:
        max_y = max(h_ys)
        tail_words = [
            w for w in page.extract_words() if w["top"] > max_y + 1.0 and w["bottom"] < 710.0
        ]
        if tail_words:
            synth_bottom = max(w["bottom"] for w in tail_words) + 2.0
            return {
                "vertical_strategy": "explicit",
                "explicit_vertical_lines": vlines,
                "horizontal_strategy": "explicit",
                "explicit_horizontal_lines": h_ys + [round(synth_bottom, 1)],
                "snap_tolerance": 2,
                "join_tolerance": 2,
            }
    return {
        "vertical_strategy": "explicit",
        "explicit_vertical_lines": vlines,
        "horizontal_strategy": "lines",
        "snap_tolerance": 2,
        "join_tolerance": 2,
    }


def parse_engine_spec(raw: str) -> tuple[int, int, int]:
    raw = raw.strip()
    if not raw:
        return (0, ENGINE_MAP[""], FAA_WEIGHT_MAP[""])
    m = re.fullmatch(r"(\d+|C)([A-Z])/(S\+|S|L|H|J)?", raw)
    if not m:
        raise ValueError(f"Unexpected Engine Number-Type/Weight cell: {raw!r}")
    count = 0 if m.group(1) == "C" else int(m.group(1))
    etype = ENGINE_MAP[m.group(2)]
    fwt = FAA_WEIGHT_MAP[m.group(3) or ""]
    return (count, etype, fwt)


def split_mfr_model(line: str, unparsed_lines: list[str]) -> tuple[str, str] | None:
    line = line.strip()
    if not line:
        return None
    if line.startswith("(any manufacturer)"):
        rest = line.removeprefix("(any manufacturer)").lstrip(" ,")
        return ("(any manufacturer)", rest)
    if "," in line:
        mfr, mdl = line.split(",", 1)
        return (mfr.strip(), mdl.strip())
    if ". " in line:
        left, right = line.split(". ", 1)
        if left and left == left.upper() and not any(c.islower() for c in left):
            return (left.strip(), right.strip())
    unparsed_lines.append(line)
    return None


def extract_appendix_a(pdf, page_range: tuple[int, int]) -> list[dict]:
    vlines = detect_vlines(pdf.pages[page_range[0]], 9, DEFAULT_VLINES_A)
    rows: list[dict] = []
    unparsed_lines: list[str] = []

    for pno in range(page_range[0], page_range[1]):
        page = pdf.pages[pno]
        settings = table_settings_with_bottom_guard(page, vlines)
        table = page.extract_table(settings) or []
        for raw_row in table:
            cells = [(c or "").strip() for c in raw_row]
            if not any(cells):
                continue
            first = cells[0]
            if first.startswith("Type") or "Designator" in first:
                continue
            if not first:
                if rows and len(cells) >= 8 and cells[7]:
                    for line in cells[7].splitlines():
                        parsed = split_mfr_model(line, unparsed_lines)
                        if parsed:
                            rows[-1]["models"].append(parsed)
                continue

            non_icao = first.endswith("*")
            desig = first.rstrip("*").strip()
            cls_code = CLASS_MAP[cells[1]]
            eng_count, eng_type, faa_wt = parse_engine_spec(cells[2])
            wtc_code = WTC_MAP[cells[3]]
            cwt_str = cells[4].strip()
            cwt = ord(cwt_str[0]) if cwt_str else 0
            srs = SRS_ROMAN[cells[5].strip()]
            lahso_str = cells[6].strip()
            lahso = int(lahso_str) if lahso_str else 0
            models: list[tuple[str, str]] = []
            for line in cells[7].splitlines():
                parsed = split_mfr_model(line, unparsed_lines)
                if parsed:
                    models.append(parsed)
            rows.append(
                {
                    "designator": desig,
                    "non_icao": non_icao,
                    "class": cls_code,
                    "engine_count": eng_count,
                    "engine_type": eng_type,
                    "faa_weight": faa_wt,
                    "icao_wtc": wtc_code,
                    "cwt": cwt,
                    "srs": srs,
                    "lahso": lahso,
                    "models": models,
                }
            )
    if unparsed_lines:
        print(
            f"WARN: {len(unparsed_lines)} unparsed model lines in Appendix A; first 5: {unparsed_lines[:5]}",
            file=sys.stderr,
        )
    return rows


def extract_appendix_d(pdf, page_range: tuple[int, int]) -> list[tuple[str, list[str]]]:
    vlines = detect_vlines(pdf.pages[page_range[0]], 3, DEFAULT_VLINES_D)
    aliases: list[tuple[str, list[str]]] = []
    for pno in range(page_range[0], page_range[1]):
        page = pdf.pages[pno]
        settings = table_settings_with_bottom_guard(page, vlines)
        table = page.extract_table(settings) or []
        for raw_row in table:
            cells = [(c or "").strip() for c in raw_row]
            if not any(cells):
                continue
            if cells[0] == "Common Name":
                continue
            names = [line.strip() for line in cells[1].splitlines() if line.strip()]
            if not cells[0]:
                if aliases:
                    aliases[-1][1].extend(names)
                continue
            aliases.append((cells[0], names))
    return aliases


def merge_notices(rows: list[dict], notices_path: Path) -> list[str]:
    if not notices_path.is_file():
        return []
    with notices_path.open("rb") as f:
        data = tomllib.load(f)
    by_desig = {r["designator"]: r for r in rows}
    active_notices: list[str] = []
    for entry in data.get("entries", []):
        notice_id = entry["notice"]
        if notice_id not in active_notices:
            active_notices.append(notice_id)
        desig = entry["designator"].strip().rstrip("*").upper()
        if desig in by_desig:
            print(
                f"NOTE: {desig} from {notice_id} is now in baseline Order; retire it from {notices_path.name}",
                file=sys.stderr,
            )
            continue
        models = [(m["manufacturer_code"].strip(), m["model"].strip()) for m in entry.get("models", [])]
        rec = {
            "designator": desig,
            "non_icao": bool(entry.get("non_icao", False)),
            "class": CLASS_MAP[entry.get("class", "Fixed-wing")],
            "engine_count": int(entry.get("engine_count", 0)),
            "engine_type": ENGINE_MAP[entry.get("engine_type", "")],
            "faa_weight": FAA_WEIGHT_MAP[entry.get("faa_weight", "")],
            "icao_wtc": WTC_MAP[entry.get("icao_wtc", "")],
            "cwt": ord(entry["cwt"][0]) if entry.get("cwt") else 0,
            "srs": int(entry.get("srs", 0)),
            "lahso": int(entry.get("lahso", 0)),
            "models": models,
        }
        rows.append(rec)
        by_desig[desig] = rec
    return active_notices


def pack_u16_str(s: str) -> bytes:
    b = s.encode("utf-8")
    return struct.pack("<H", len(b)) + b


def pack_u8_str(s: str) -> bytes:
    b = s.encode("utf-8")
    return struct.pack("<B", len(b)) + b


def encode_actyp01(
    edition: str,
    effective_date: str,
    source_sha256: str,
    notices: list[str],
    aliases: list[tuple[str, list[str]]],
    rows: list[dict],
) -> bytes:
    rows = sorted(rows, key=lambda r: r["designator"])
    mfr_map: dict[str, int] = {}
    mfr_list: list[str] = []

    def intern(code: str) -> int:
        if code not in mfr_map:
            mfr_map[code] = len(mfr_list)
            mfr_list.append(code)
        return mfr_map[code]

    for code, _ in aliases:
        intern(code)
    for rec in rows:
        for mfr, _ in rec["models"]:
            intern(mfr)

    buf = bytearray()
    buf.extend(MAGIC)
    buf.extend(struct.pack("<H", VERSION))
    buf.extend(pack_u16_str(edition))
    buf.extend(pack_u16_str(effective_date))
    buf.extend(pack_u16_str(source_sha256))
    buf.extend(struct.pack("<H", len(notices)))
    for n in notices:
        buf.extend(pack_u16_str(n))

    buf.extend(struct.pack("<H", len(mfr_list)))
    for m in mfr_list:
        buf.extend(pack_u16_str(m))

    buf.extend(struct.pack("<H", len(aliases)))
    for code, full_names in aliases:
        buf.extend(struct.pack("<HH", intern(code), len(full_names)))
        for full in full_names:
            buf.extend(pack_u16_str(full))

    buf.extend(struct.pack("<H", len(rows)))
    for rec in rows:
        buf.extend(pack_u8_str(rec["designator"]))
        buf.extend(
            struct.pack(
                "<BBBBBBBBBH",
                1 if rec["non_icao"] else 0,
                rec["class"],
                rec["engine_count"],
                rec["engine_type"],
                rec["faa_weight"],
                rec["icao_wtc"],
                rec["cwt"],
                rec["srs"],
                rec["lahso"],
                len(rec["models"]),
            )
        )
        for mfr, mdl in rec["models"]:
            buf.extend(struct.pack("<H", intern(mfr)))
            buf.extend(pack_u16_str(mdl))
    return bytes(buf)


def decode_actyp01_summary(raw: bytes) -> tuple[str, dict[str, str]]:
    if not raw.startswith(MAGIC):
        raise ValueError("Invalid ACTYP01 magic")
    pos = len(MAGIC) + 2

    def read_u16() -> int:
        nonlocal pos
        v = struct.unpack_from("<H", raw, pos)[0]
        pos += 2
        return v

    def read_u8() -> int:
        nonlocal pos
        v = raw[pos]
        pos += 1
        return v

    def read_str_u16() -> str:
        nonlocal pos
        n = read_u16()
        s = raw[pos : pos + n].decode("utf-8")
        pos += n
        return s

    def read_str_u8() -> str:
        nonlocal pos
        n = read_u8()
        s = raw[pos : pos + n].decode("utf-8")
        pos += n
        return s

    edition = read_str_u16()
    _effective = read_str_u16()
    _sha = read_str_u16()
    for _ in range(read_u16()):
        read_str_u16()
    for _ in range(read_u16()):
        read_str_u16()
    for _ in range(read_u16()):
        pos += 2
        for _ in range(read_u16()):
            read_str_u16()

    wtcs: dict[str, str] = {}
    for _ in range(read_u16()):
        desig = read_str_u8()
        pos += 5
        wtc = WTC_NAMES.get(read_u8(), "?")
        pos += 3
        mcount = read_u16()
        for _ in range(mcount):
            pos += 2
            read_str_u16()
        wtcs[desig] = wtc
    return edition, wtcs


def format_diff(old_path: Path, new_edition: str, new_rows: list[dict]) -> str:
    old_edition, old_wtc = decode_actyp01_summary(old_path.read_bytes())
    new_wtc = {r["designator"]: WTC_NAMES.get(r["icao_wtc"], "?") for r in new_rows}
    added = sorted(set(new_wtc) - set(old_wtc))
    removed = sorted(set(old_wtc) - set(new_wtc))
    changed = sorted(d for d in (set(new_wtc) & set(old_wtc)) if old_wtc[d] != new_wtc[d])
    lm_highlights = [d for d in changed if "Light/Medium" in (old_wtc[d], new_wtc[d])]

    lines = [
        f"## FAA Order JO 7360.1 Update: `{old_edition}` -> `{new_edition}`",
        "",
        f"- Total designators: {len(old_wtc)} -> {len(new_wtc)}",
        f"- Added: {len(added)}",
        f"- Removed: {len(removed)}",
        f"- WTC changes: {len(changed)} (`L/M` highlighted: {len(lm_highlights)})",
    ]
    if added:
        lines.append(f"\n### Added (`{len(added)}`)\n`{', '.join(added[:80])}`")
    if removed:
        lines.append(f"\n### Removed (`{len(removed)}`)\n`{', '.join(removed[:80])}`")
    if changed:
        lines.append("\n### WTC Changes")
        for d in changed[:80]:
            tag = " **[L/M]**" if d in lm_highlights else ""
            lines.append(f"- `{d}`: `{old_wtc[d]}` -> `{new_wtc[d]}`{tag}")
    return "\n".join(lines) + "\n"


def fetch_pdf(url: str, expected_sha: str, dest: Path) -> Path:
    dest.parent.mkdir(parents=True, exist_ok=True)
    req = urllib.request.Request(url, headers={"User-Agent": "SokolyFlightbag/1.0"})
    with urllib.request.urlopen(req, timeout=60) as resp:
        payload = resp.read()
    digest = hashlib.sha256(payload).hexdigest()
    if expected_sha and digest != expected_sha:
        raise RuntimeError(f"SHA-256 mismatch for {url}: expected {expected_sha}, got {digest}")
    dest.write_bytes(payload)
    return dest


def main() -> int:
    parser = argparse.ArgumentParser(description="Compile FAA JO 7360.1 PDF + Notices into ACTYP01 binary pack.")
    parser.add_argument("--pdf", type=Path, help="Local JO 7360.1 PDF path")
    parser.add_argument("--fetch", action="store_true", help="Download PDF from data/jo7360_sources.toml")
    parser.add_argument("--sources", type=Path, default=Path("data/jo7360_sources.toml"))
    parser.add_argument("--notices", type=Path, default=Path("data/jo7360_notices.toml"))
    parser.add_argument("--out", type=Path, default=Path("crates/flightbag-aircraft/data/aircraft_types.bin"))
    parser.add_argument("--diff-against", type=Path, help="Print Markdown diff vs existing ACTYP01 file")
    args = parser.parse_args()

    import pdfplumber  # Imported lazily so --help works without pdfplumber installed.

    with args.sources.open("rb") as f:
        src_cfg = tomllib.load(f)
    order_cfg = src_cfg["order"]

    if args.pdf:
        pdf_path = args.pdf
    elif args.fetch:
        cache_pdf = Path("target/jo7360_cache") / f"{order_cfg['edition'].replace(' ', '_')}.pdf"
        pdf_path = fetch_pdf(order_cfg["pdf_url"], order_cfg.get("sha256", ""), cache_pdf)
    else:
        raise SystemExit("Pass --pdf <path> or --fetch")

    pdf_sha256 = hashlib.sha256(pdf_path.read_bytes()).hexdigest()
    if order_cfg.get("sha256") and pdf_sha256 != order_cfg["sha256"]:
        raise RuntimeError(
            f"PDF SHA-256 {pdf_sha256} does not match pinned {order_cfg['sha256']} in {args.sources}"
        )

    with pdfplumber.open(pdf_path) as pdf:
        range_a, range_d = detect_appendix_ranges(pdf)
        rows = extract_appendix_a(pdf, range_a)
        aliases = extract_appendix_d(pdf, range_d)

    active_notices = merge_notices(rows, args.notices)
    designators = [r["designator"] for r in rows]
    if len(designators) != len(set(designators)):
        raise RuntimeError("Duplicate designators extracted from JO 7360.1")
    if len(rows) < 2700:
        raise RuntimeError(f"Expected >= 2700 designators, extracted only {len(rows)}")
    for required in ("BE20", "B350", "ZZZZ", "C172", "EL2"):
        if required not in set(designators):
            raise RuntimeError(f"Required designator {required} missing after build")

    if args.diff_against and args.diff_against.is_file():
        print(format_diff(args.diff_against, order_cfg["edition"], rows))

    pack = encode_actyp01(
        edition=order_cfg["edition"],
        effective_date=order_cfg["effective_date"],
        source_sha256=pdf_sha256,
        notices=active_notices,
        aliases=aliases,
        rows=rows,
    )
    args.out.parent.mkdir(parents=True, exist_ok=True)
    args.out.write_bytes(pack)
    print(
        f"Wrote {args.out} ({len(pack)} bytes): {len(rows)} designators, "
        f"{len(aliases)} manufacturer aliases, notices={active_notices}"
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
