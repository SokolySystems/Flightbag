#!/usr/bin/env python3
"""
Build Flightbag airport surface vector tiles (`airport_surface.pmtiles`),
provenance manifest (`airport_surface_manifest.json`), and compact 3D SVS
descriptor (`airport_surface_svs.json`).

Sources (zero X-Plane Scenery Gateway):
- FAA AIS ArcGIS FeatureServers (AM_Taxiway, AM_Apron, AM_Hotspot,
  AM_Special_Movement, AM_Stopway, AM_Building, AM_Runway)
- FAA NASR 28-day CSV (APT_BASE, APT_RWY, APT_RWY_END, FRQ)
- Overture Maps base/infrastructure (`subtype='airport'`: taxiway, taxilane,
  airport_gate, apron)
- Structured sub-apron overrides (`styles/airport_surface_overrides.json`)
"""

from __future__ import annotations

import argparse
import csv
import datetime as dt
import glob
import hashlib
import io
import json
import math
import os
import re
import shutil
import sqlite3
import struct
import subprocess
import time
import urllib.parse
import urllib.request
import zipfile
from concurrent.futures import ThreadPoolExecutor, as_completed
from pathlib import Path

FAA_BASE = "https://services6.arcgis.com/ssFJjBXIUyZDrSYZ/arcgis/rest/services"
FAA_LAYERS = [
    "AM_Taxiway",
    "AM_Apron",
    "AM_Hotspot",
    "AM_Special_Movement",
    "AM_Stopway",
    "AM_Building",
    "AM_Runway",
]
OVERTURE_S3_BUCKET = "https://overturemaps-us-west-2.s3.amazonaws.com"
DEFAULT_OVERTURE_RELEASE = "2026-11-18.0"
US_BBOX = (-179.9, 17.5, -64.0, 71.6)
OGR2OGR_BIN = os.environ.get("OGR2OGR_BIN", "/opt/homebrew/bin/ogr2ogr")
OGRINFO_BIN = os.environ.get("OGRINFO_BIN", "/opt/homebrew/bin/ogrinfo")

PRIORITY_AIRPORTS = [
    "KEWR", "KJFK", "KLGA", "KTEB", "KMMU", "KCDW", "KSMQ", "KLDJ",
    "KHPN", "KFRG", "KTTN", "KBLM", "47N", "N51", "KDOV", "KPHL",
    "KORF", "KSNA", "KDCA", "KIAD", "KBWI", "KADW", "KWAL", "KSEA",
    "KCOS", "KBOS", "KATL", "KORD", "KDFW", "KDEN", "KLAX", "KSFO",
    "KSLC", "KMIA",
]
MILITARY_OWNERSHIP = frozenset({"MA", "MN", "MR", "CG"})
HARD_SURFACE_TOKENS = frozenset({"ASPH", "CONC", "PEM", "BRICK", "BITUM"})

STAND_DIMS_M = {
    "A": (15.0, 14.0),
    "B": (24.0, 22.0),
    "C": (33.0, 34.0),
    "D": (46.0, 46.0),
    "E": (58.0, 58.0),
    "F": (72.0, 70.0),
}

EARTH_R_M = 6378137.0


def log(msg: str) -> None:
    print(f"[build-airport-surface] {msg}", flush=True)


def http_get_text(url: str, timeout: int = 30, retries: int = 3) -> str:
    last_err = None
    for attempt in range(retries):
        try:
            req = urllib.request.Request(
                url,
                headers={"User-Agent": "FlightbagSurfaceBuilder/2.0"},
            )
            with urllib.request.urlopen(req, timeout=timeout) as resp:
                return resp.read().decode("utf-8")
        except Exception as exc:
            last_err = exc
            time.sleep(0.8 * (attempt + 1))
    raise RuntimeError(f"GET failed for {url}: {last_err}")


def http_get_json(url: str, timeout: int = 30, retries: int = 3):
    return json.loads(http_get_text(url, timeout=timeout, retries=retries))


def fetch_faa_layer(layer: str, cache_dir: Path, refresh: bool) -> dict:
    out_path = cache_dir / f"{layer}.geojson"
    if out_path.is_file() and not refresh:
        with out_path.open("r", encoding="utf-8") as f:
            return json.load(f)

    log(f"Fetching FAA AIS {layer} (paginated GeoJSON)...")
    features = []
    offset = 0
    page_size = 1000
    while True:
        params = urllib.parse.urlencode({
            "where": "1=1",
            "outFields": "*",
            "returnGeometry": "true",
            "outSR": "4326",
            "resultOffset": str(offset),
            "resultRecordCount": str(page_size),
            "f": "geojson",
        })
        url = f"{FAA_BASE}/{layer}/FeatureServer/0/query?{params}"
        page = http_get_json(url, timeout=45)
        batch = page.get("features") or []
        features.extend(batch)
        props = page.get("properties") or {}
        exceeded = bool(page.get("exceededTransferLimit") or props.get("exceededTransferLimit"))
        if not batch or (len(batch) < page_size and not exceeded):
            break
        offset += len(batch)

    doc = {"type": "FeatureCollection", "features": features}
    tmp = out_path.with_suffix(".geojson.tmp")
    with tmp.open("w", encoding="utf-8") as f:
        json.dump(doc, f)
    tmp.replace(out_path)
    log(f"  Cached {layer}: {len(features)} features")
    return doc


def sync_overture_airport_infra(ov_cache: Path, release: str, refresh: bool) -> Path:
    """Download/cache US airport infrastructure from Overture Maps release Parquet files."""
    out_gpkg = ov_cache / f"us_airport_infra_{release}.gpkg"
    if out_gpkg.is_file() and out_gpkg.stat().st_size > 1_000_000 and not refresh:
        return out_gpkg

    if not shutil.which(OGR2OGR_BIN) and not Path(OGR2OGR_BIN).is_file():
        raise RuntimeError(f"ogr2ogr not found at {OGR2OGR_BIN}")

    log(f"Listing Overture Maps {release} base/infrastructure S3 Parquet parts...")
    list_url = f"{OVERTURE_S3_BUCKET}/?list-type=2&prefix=release/{release}/theme=base/type=infrastructure/"
    xml_txt = http_get_text(list_url, timeout=30)
    keys = [k for k in re.findall(r"<Key>([^<]+)</Key>", xml_txt) if k.endswith(".parquet")]
    if not keys:
        raise RuntimeError(f"No Overture infrastructure Parquet files found for release {release}")

    us_keys = []
    ux0, uy0, ux1, uy1 = US_BBOX
    for k in keys:
        vs = f"/vsicurl/{OVERTURE_S3_BUCKET}/{k}"
        out = subprocess.run([OGRINFO_BIN, "-ro", "-al", "-so", vs], capture_output=True, text=True).stdout
        m = re.search(r"Extent:\s*\(([^)]+)\)\s*-\s*\(([^)]+)\)", out)
        if not m:
            continue
        x0, y0 = map(float, m.group(1).split(","))
        x1, y1 = map(float, m.group(2).split(","))
        if x1 >= ux0 and x0 <= ux1 and y1 >= uy0 and y0 <= uy1:
            us_keys.append(k)

    log(f"Extracting US airport infrastructure from {len(us_keys)} Overture Parquet parts...")
    tmp_dir = ov_cache / "_tmp_extract"
    if tmp_dir.exists():
        shutil.rmtree(tmp_dir)
    tmp_dir.mkdir(parents=True, exist_ok=True)

    def extract_part(idx: int, key: str) -> Path | None:
        part_gpkg = tmp_dir / f"part_{idx:02d}.gpkg"
        vs = f"/vsicurl/{OVERTURE_S3_BUCKET}/{key}"
        cmd = [
            OGR2OGR_BIN, "-f", "GPKG", str(part_gpkg), vs,
            "-nln", "airport_infra",
            "-nlt", "GEOMETRY",
            "-spat", str(ux0), str(uy0), str(ux1), str(uy1),
            "-where", "subtype='airport'",
            "-select", "id,subtype,class,source_tags",
        ]
        subprocess.run(cmd, check=True)
        return part_gpkg if part_gpkg.is_file() and part_gpkg.stat().st_size > 0 else None

    part_paths: list[Path] = []
    with ThreadPoolExecutor(max_workers=4) as pool:
        futs = [pool.submit(extract_part, idx, k) for idx, k in enumerate(us_keys)]
        for fut in as_completed(futs):
            p = fut.result()
            if p is not None:
                part_paths.append(p)
    part_paths.sort()

    tmp_merged = ov_cache / f"_tmp_us_airport_infra_{release}.gpkg"
    if tmp_merged.exists():
        tmp_merged.unlink()
    for p in part_paths:
        cnt = sqlite3.connect(str(p)).execute("SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='airport_infra'").fetchone()[0]
        if cnt == 0:
            continue
        cmd = [OGR2OGR_BIN, "-f", "GPKG"]
        if tmp_merged.exists():
            cmd.extend(["-update", "-append"])
        cmd.extend(["-nln", "airport_infra", "-nlt", "GEOMETRY", str(tmp_merged), str(p)])
        subprocess.run(cmd, check=True)

    shutil.rmtree(tmp_dir, ignore_errors=True)
    tmp_merged.replace(out_gpkg)
    total = sqlite3.connect(str(out_gpkg)).execute("SELECT COUNT(*) FROM airport_infra").fetchone()[0]
    log(f"Cached {out_gpkg.name}: {total} airport features ({out_gpkg.stat().st_size / 1048576:.1f} MiB)")
    return out_gpkg


# --- Pure Python GPKG WKB Decoder ---

def _read_wkb_coords(buf: bytes, off: int, bo: str, stride: int, count: int) -> tuple[list[tuple[float, float]], int]:
    pts = []
    fmt = bo + "dd"
    for _ in range(count):
        x, y = struct.unpack_from(fmt, buf, off)
        pts.append((x, y))
        off += stride
    return pts, off


def _parse_wkb(buf: bytes, off: int = 0) -> tuple[dict | None, int]:
    if off + 5 > len(buf):
        return None, off
    bo = "<" if buf[off] == 1 else ">"
    wtype = struct.unpack_from(bo + "I", buf, off + 1)[0]
    off += 5
    base_type = wtype & 0xFF
    has_z = bool((wtype & 0x80000000) or (wtype // 1000) in (1, 3))
    has_m = bool((wtype & 0x40000000) or (wtype // 1000) in (2, 3))
    stride = 16 + (8 if has_z else 0) + (8 if has_m else 0)

    if base_type == 1:  # Point
        x, y = struct.unpack_from(bo + "dd", buf, off)
        return {"type": "Point", "coordinates": [x, y]}, off + stride
    if base_type == 2:  # LineString
        n = struct.unpack_from(bo + "I", buf, off)[0]
        pts, off = _read_wkb_coords(buf, off + 4, bo, stride, n)
        return {"type": "LineString", "coordinates": [[p[0], p[1]] for p in pts]}, off
    if base_type == 3:  # Polygon
        nr = struct.unpack_from(bo + "I", buf, off)[0]
        off += 4
        rings = []
        for _ in range(nr):
            np = struct.unpack_from(bo + "I", buf, off)[0]
            pts, off = _read_wkb_coords(buf, off + 4, bo, stride, np)
            rings.append([[p[0], p[1]] for p in pts])
        return {"type": "Polygon", "coordinates": rings}, off
    if base_type in (4, 5, 6, 7):
        nc = struct.unpack_from(bo + "I", buf, off)[0]
        off += 4
        geoms = []
        for _ in range(nc):
            g, off = _parse_wkb(buf, off)
            if g is not None:
                geoms.append(g)
        if base_type == 4:
            return {"type": "MultiPoint", "coordinates": [g["coordinates"] for g in geoms]}, off
        if base_type == 5:
            return {"type": "MultiLineString", "coordinates": [g["coordinates"] for g in geoms]}, off
        if base_type == 6:
            return {"type": "MultiPolygon", "coordinates": [g["coordinates"] for g in geoms]}, off
        return {"type": "GeometryCollection", "geometries": geoms}, off
    return None, off


def decode_gpkg_geom(blob: bytes) -> dict | None:
    if not blob or len(blob) < 8 or blob[:2] != b"GP":
        return None
    flags = blob[3]
    env_ind = (flags >> 1) & 0x7
    env_sizes = {0: 0, 1: 32, 2: 48, 3: 48, 4: 64}
    if env_ind not in env_sizes:
        return None
    wkb_off = 8 + env_sizes[env_ind]
    geom, _ = _parse_wkb(blob, wkb_off)
    return geom


def query_overture_bbox(conn: sqlite3.Connection, bbox: tuple[float, float, float, float]) -> list[dict]:
    minx, miny, maxx, maxy = bbox
    rows = conn.execute(
        """
        SELECT a.class, a.source_tags, a.geometry
        FROM airport_infra a
        JOIN rtree_airport_infra_geometry r ON a.fid = r.id
        WHERE r.maxx >= ? AND r.minx <= ? AND r.maxy >= ? AND r.miny <= ?
          AND a.class IN ('taxiway', 'taxilane', 'airport_gate', 'apron')
        """,
        (minx, maxx, miny, maxy),
    ).fetchall()
    out = []
    for cls, stags_raw, blob in rows:
        geom = decode_gpkg_geom(blob)
        if geom is None:
            continue
        tags = {}
        if stags_raw:
            try:
                tags = json.loads(stags_raw) if isinstance(stags_raw, str) else {}
            except Exception:
                tags = {}
        out.append({"class": cls, "tags": tags, "geometry": geom})
    return out


# --- FAA NASR & Local ENU Helpers ---

def dms_to_deg(val: str) -> float | None:
    s = (val or "").strip()
    if not s:
        return None
    if "-" in s and s[-1] in "NSEW":
        hemi = s[-1]
        parts = s[:-1].split("-")
        try:
            d = float(parts[0])
            m = float(parts[1]) if len(parts) > 1 else 0.0
            sec = float(parts[2]) if len(parts) > 2 else 0.0
            deg = d + m / 60.0 + sec / 3600.0
            return -deg if hemi in "SW" else deg
        except Exception:
            return None
    try:
        return float(s)
    except Exception:
        return None


def load_nasr_data(cache_root: Path, cycle: str) -> tuple[dict, dict, dict, dict]:
    zip_candidates = sorted(glob.glob(str(cache_root / cycle / "*Effective*.zip")))
    if not zip_candidates:
        zip_candidates = sorted(glob.glob(str(cache_root / "*" / "*Effective*.zip")))
    if not zip_candidates:
        log("Warning: NASR cycle zip not found locally; skipping NASR runway/freq enrichment")
        return {}, {}, {}, {}, {}

    nasr_zip = Path(zip_candidates[-1])
    log(f"Reading FAA NASR CSV from {nasr_zip.name}...")
    runways_by_site: dict[str, dict] = {}
    apt_id_map: dict[str, str] = {}
    apt_coords: dict[str, tuple[float, float]] = {}
    apt_meta: dict[str, dict] = {}
    freqs_by_icao: dict[str, list] = {}
    ils_map: dict[tuple[str, str, str], dict] = {}

    with zipfile.ZipFile(nasr_zip) as outer:
        csv_zips = [n for n in outer.namelist() if n.endswith("_CSV.zip")]
        if not csv_zips:
            return {}, {}, {}, {}, {}
        inner_bytes = outer.read(csv_zips[0])
        with zipfile.ZipFile(io.BytesIO(inner_bytes)) as inner:
            if "APT_BASE.csv" in inner.namelist():
                with io.TextIOWrapper(inner.open("APT_BASE.csv"), encoding="utf-8", errors="replace") as f:
                    for row in csv.DictReader(f):
                        arpt_id = (row.get("ARPT_ID") or "").strip().upper()
                        icao = (row.get("ICAO_ID") or "").strip().upper() or (
                            f"K{arpt_id}" if len(arpt_id) == 3 and arpt_id.isalpha() else arpt_id
                        )
                        if arpt_id:
                            apt_id_map[arpt_id] = icao
                        status = (row.get("ARPT_STATUS") or "").strip().upper()
                        site_type = (row.get("SITE_TYPE_CODE") or "").strip().upper()
                        ownership = (row.get("OWNERSHIP_TYPE_CODE") or "").strip().upper()
                        twr = (row.get("TWR_TYPE_CODE") or "").strip().upper()
                        lat = dms_to_deg(row.get("LAT_DECIMAL") or "")
                        lon = dms_to_deg(row.get("LONG_DECIMAL") or "")
                        try:
                            elev_ft = float(row.get("ELEV") or 0.0)
                        except Exception:
                            elev_ft = 0.0
                        if icao and lat and lon:
                            apt_coords[icao] = (lat, lon)
                        if icao and status == "O" and site_type == "A":
                            apt_meta[icao] = {
                                "ownership": ownership,
                                "towered": twr.startswith("ATCT"),
                                "longest_ft": 0.0,
                                "has_hard": False,
                                "elev_ft": elev_ft,
                            }
            if "APT_RWY.csv" in inner.namelist():
                with io.TextIOWrapper(inner.open("APT_RWY.csv"), encoding="utf-8", errors="replace") as f:
                    for row in csv.DictReader(f):
                        arpt_id = (row.get("ARPT_ID") or "").strip().upper()
                        icao = apt_id_map.get(arpt_id, arpt_id)
                        rwy_id = (row.get("RWY_ID") or "").strip()
                        try:
                            w_m = float(row.get("RWY_WIDTH") or 0) * 0.3048
                        except Exception:
                            w_m = 0.0
                        try:
                            l_ft = float(row.get("RWY_LEN") or 0)
                        except Exception:
                            l_ft = 0.0
                        surf = (row.get("SURFACE_TYPE_CODE") or "").strip().upper()
                        hard = any(tok in surf for tok in HARD_SURFACE_TOKENS)
                        if icao in apt_meta:
                            apt_meta[icao]["longest_ft"] = max(apt_meta[icao]["longest_ft"], l_ft)
                            if hard:
                                apt_meta[icao]["has_hard"] = True
                        if icao and rwy_id:
                            runways_by_site.setdefault(icao, {})[rwy_id] = {"width_m": w_m, "ends": {}, "disp": {}, "hard": hard}
            if "APT_RWY_END.csv" in inner.namelist():
                with io.TextIOWrapper(inner.open("APT_RWY_END.csv"), encoding="utf-8", errors="replace") as f:
                    for row in csv.DictReader(f):
                        arpt_id = (row.get("ARPT_ID") or "").strip().upper()
                        icao = apt_id_map.get(arpt_id, arpt_id)
                        rwy_id = (row.get("RWY_ID") or "").strip()
                        end_id = (row.get("RWY_END_ID") or "").strip()
                        lat = dms_to_deg(row.get("LAT_DECIMAL") or "")
                        lon = dms_to_deg(row.get("LONG_DECIMAL") or "")
                        try:
                            disp_m = float(row.get("DISPLACED_THR_LEN") or 0) * 0.3048
                        except Exception:
                            disp_m = 0.0
                        if icao in runways_by_site and rwy_id in runways_by_site[icao] and lat and lon:
                            runways_by_site[icao][rwy_id]["ends"][end_id] = (lat, lon)
                            runways_by_site[icao][rwy_id].setdefault("disp", {})[end_id] = disp_m
            if "FRQ.csv" in inner.namelist():
                with io.TextIOWrapper(inner.open("FRQ.csv"), encoding="utf-8", errors="replace") as f:
                    for row in csv.DictReader(f):
                        fac = (row.get("FACILITY") or "").strip().upper()
                        use = (row.get("FREQ_USE") or "").strip().upper()
                        freq = (row.get("FREQ") or "").strip()
                        if fac and freq and any(k in use for k in ("RAMP", "METERING", "GND", "APRON")):
                            icao = apt_id_map.get(fac, fac)
                            freqs_by_icao.setdefault(icao, []).append({"freq": freq, "use": use})
            if "ILS_BASE.csv" in inner.namelist():
                with io.TextIOWrapper(inner.open("ILS_BASE.csv"), encoding="utf-8", errors="replace") as f:
                    for row in csv.DictReader(f):
                        status = (row.get("COMPONENT_STATUS") or "").upper()
                        if "OPERATIONAL" not in status:
                            continue
                        arpt_id = (row.get("ARPT_ID") or "").strip().upper()
                        icao = apt_id_map.get(arpt_id, arpt_id)
                        rwy_end = (row.get("RWY_END_ID") or "").strip().upper()
                        loc_id = (row.get("ILS_LOC_ID") or "").strip().upper()
                        lat = dms_to_deg(row.get("LAT_DECIMAL") or "")
                        lon = dms_to_deg(row.get("LONG_DECIMAL") or "")
                        if icao and rwy_end:
                            ils_map[(icao, rwy_end, loc_id)] = {
                                "rwy_end": rwy_end,
                                "cat": (row.get("CATEGORY") or "").strip().upper(),
                                "loc_lat": lat,
                                "loc_lon": lon,
                                "gs_lat": None,
                                "gs_lon": None,
                            }
            if "ILS_GS.csv" in inner.namelist():
                with io.TextIOWrapper(inner.open("ILS_GS.csv"), encoding="utf-8", errors="replace") as f:
                    for row in csv.DictReader(f):
                        arpt_id = (row.get("ARPT_ID") or "").strip().upper()
                        icao = apt_id_map.get(arpt_id, arpt_id)
                        rwy_end = (row.get("RWY_END_ID") or "").strip().upper()
                        loc_id = (row.get("ILS_LOC_ID") or "").strip().upper()
                        lat = dms_to_deg(row.get("LAT_DECIMAL") or "")
                        lon = dms_to_deg(row.get("LONG_DECIMAL") or "")
                        key = (icao, rwy_end, loc_id)
                        if key in ils_map and lat and lon:
                            ils_map[key]["gs_lat"] = lat
                            ils_map[key]["gs_lon"] = lon
    ils_by_icao: dict[str, list[dict]] = {}
    for (icao, _, _), item in ils_map.items():
        ils_by_icao.setdefault(icao, []).append(item)
    return runways_by_site, freqs_by_icao, apt_coords, apt_meta, ils_by_icao


def ll_to_enu(lat: float, lon: float, ref_lat: float, ref_lon: float) -> tuple[float, float]:
    cos_lat = math.cos(math.radians(ref_lat))
    x = math.radians(lon - ref_lon) * EARTH_R_M * cos_lat
    y = math.radians(lat - ref_lat) * EARTH_R_M
    return x, y


def enu_to_ll(x: float, y: float, ref_lat: float, ref_lon: float) -> tuple[float, float]:
    cos_lat = max(0.1, math.cos(math.radians(ref_lat)))
    lon = ref_lon + math.degrees(x / (EARTH_R_M * cos_lat))
    lat = ref_lat + math.degrees(y / EARTH_R_M)
    return round(lon, 7), round(lat, 7)


def poly_area_2d(pts: list[tuple[float, float]]) -> float:
    s = 0.0
    for i in range(len(pts)):
        x1, y1 = pts[i]
        x2, y2 = pts[(i + 1) % len(pts)]
        s += x1 * y2 - x2 * y1
    return 0.5 * s


def polyline_length_enu(pts: list[tuple[float, float]]) -> float:
    return sum(
        math.hypot(pts[i + 1][0] - pts[i][0], pts[i + 1][1] - pts[i][1])
        for i in range(len(pts) - 1)
    )


def fillet_polyline_enu(
    pts: list[tuple[float, float]],
    radius_m: float = 10.0,
    min_turn_deg: float = 20.0,
    arc_steps: int = 6,
) -> list[tuple[float, float]]:
    """Round sharp polyline corners (> min_turn_deg) with tangent circular arcs in ENU metres."""
    if len(pts) < 3:
        return pts
    min_turn_rad = math.radians(min_turn_deg)
    out: list[tuple[float, float]] = [pts[0]]
    for i in range(1, len(pts) - 1):
        ax, ay = pts[i - 1]
        bx, by = pts[i]
        cx, cy = pts[i + 1]
        d_in = math.hypot(bx - ax, by - ay)
        d_out = math.hypot(cx - bx, cy - by)
        if d_in < 1.2 or d_out < 1.2:
            out.append((bx, by))
            continue
        ux_in, uy_in = (bx - ax) / d_in, (by - ay) / d_in
        ux_out, uy_out = (cx - bx) / d_out, (cy - by) / d_out
        dot = max(-1.0, min(1.0, ux_in * ux_out + uy_in * uy_out))
        theta = math.acos(dot)
        if theta < min_turn_rad or theta > math.pi - 0.08:
            out.append((bx, by))
            continue
        tan_half = math.tan(0.5 * theta)
        trim = min(radius_m * tan_half, 0.42 * d_in, 0.42 * d_out)
        if trim < 0.8 or tan_half < 1e-4:
            out.append((bx, by))
            continue
        r_eff = trim / tan_half
        t1x, t1y = bx - ux_in * trim, by - uy_in * trim
        t2x, t2y = bx + ux_out * trim, by + uy_out * trim
        cross = ux_in * uy_out - uy_in * ux_out
        sgn = 1.0 if cross > 0.0 else -1.0
        ox = t1x + (-sgn * uy_in) * r_eff
        oy = t1y + (sgn * ux_in) * r_eff
        a1 = math.atan2(t1y - oy, t1x - ox)
        out.append((t1x, t1y))
        for k in range(1, arc_steps):
            ang = a1 + sgn * theta * (k / arc_steps)
            out.append((ox + r_eff * math.cos(ang), oy + r_eff * math.sin(ang)))
        out.append((t2x, t2y))
    out.append(pts[-1])
    return out


def circle_poly_enu(cx: float, cy: float, radius_m: float, steps: int = 12) -> list[tuple[float, float]]:
    return [
        (cx + radius_m * math.cos(2.0 * math.pi * k / steps), cy + radius_m * math.sin(2.0 * math.pi * k / steps))
        for k in range(steps)
    ]


def clip_poly_rect_2d(
    poly: list[tuple[float, float]],
    x0: float,
    x1: float,
    y0: float,
    y1: float,
) -> list[tuple[float, float]]:
    """Sutherland-Hodgman polygon clip against axis-aligned rectangle [x0, x1] x [y0, y1]."""
    def clip_edge(pts: list[tuple[float, float]], inside_fn, intersect_fn) -> list[tuple[float, float]]:
        if not pts:
            return []
        res: list[tuple[float, float]] = []
        prev = pts[-1]
        prev_in = inside_fn(prev)
        for cur in pts:
            cur_in = inside_fn(cur)
            if cur_in:
                if not prev_in:
                    res.append(intersect_fn(prev, cur))
                res.append(cur)
            elif prev_in:
                res.append(intersect_fn(prev, cur))
            prev, prev_in = cur, cur_in
        return res

    def ix_x(x_val: float, a: tuple[float, float], b: tuple[float, float]) -> tuple[float, float]:
        dx = b[0] - a[0]
        t = 0.0 if abs(dx) < 1e-9 else (x_val - a[0]) / dx
        return (x_val, a[1] + t * (b[1] - a[1]))

    def ix_y(y_val: float, a: tuple[float, float], b: tuple[float, float]) -> tuple[float, float]:
        dy = b[1] - a[1]
        t = 0.0 if abs(dy) < 1e-9 else (y_val - a[1]) / dy
        return (a[0] + t * (b[0] - a[0]), y_val)

    pts = list(poly)
    pts = clip_edge(pts, lambda p: p[0] >= x0, lambda a, b: ix_x(x0, a, b))
    pts = clip_edge(pts, lambda p: p[0] <= x1, lambda a, b: ix_x(x1, a, b))
    pts = clip_edge(pts, lambda p: p[1] >= y0, lambda a, b: ix_y(y0, a, b))
    pts = clip_edge(pts, lambda p: p[1] <= y1, lambda a, b: ix_y(y1, a, b))
    return pts


# FAA AC 150/5340-1M Appendix B / Fig A-1 vector character quads in normalized [0..1]x[0..1] cell
_TOP_CAP = [(0.00, 0.835), (1.00, 0.835), (0.80, 1.00), (0.20, 1.00)]
_BOT_CAP = [(0.20, 0.00), (0.80, 0.00), (1.00, 0.165), (0.00, 0.165)]


def _rq(u0: float, u1: float, v0: float, v1: float) -> list[tuple[float, float]]:
    return [(u0, v0), (u1, v0), (u1, v1), (u0, v1)]


SPHPS_GLYPHS: dict[str, list[list[tuple[float, float]]]] = {
    "0": [_BOT_CAP, _TOP_CAP, _rq(0.00, 0.25, 0.165, 0.835), _rq(0.75, 1.00, 0.165, 0.835)],
    "1": [_rq(0.42, 0.78, 0.00, 1.00), [(0.10, 0.72), (0.42, 0.835), (0.42, 1.00), (0.10, 0.86)]],
    "2": [_TOP_CAP, _rq(0.00, 0.25, 0.72, 0.835), _rq(0.75, 1.00, 0.56, 0.835), [(0.00, 0.165), (0.34, 0.165), (1.00, 0.56), (0.70, 0.56)], _rq(0.00, 1.00, 0.00, 0.165)],
    "3": [_BOT_CAP, _TOP_CAP, _rq(0.00, 0.25, 0.73, 0.835), _rq(0.00, 0.25, 0.165, 0.27), _rq(0.75, 1.00, 0.57, 0.835), _rq(0.32, 0.88, 0.43, 0.57), _rq(0.75, 1.00, 0.165, 0.43)],
    "4": [_rq(0.66, 0.92, 0.00, 1.00), _rq(0.00, 0.66, 0.27, 0.44), _rq(0.92, 1.00, 0.27, 0.44), [(0.00, 0.44), (0.28, 0.44), (0.66, 1.00), (0.40, 1.00)]],
    "5": [_rq(0.00, 1.00, 0.835, 1.00), _rq(0.00, 0.25, 0.46, 0.835), [(0.25, 0.46), (1.00, 0.46), (0.84, 0.62), (0.25, 0.62)], _rq(0.75, 1.00, 0.165, 0.46), _BOT_CAP, _rq(0.00, 0.25, 0.165, 0.28)],
    "6": [_BOT_CAP, _TOP_CAP, _rq(0.00, 0.25, 0.165, 0.835), _rq(0.75, 1.00, 0.72, 0.835), [(0.25, 0.44), (1.00, 0.44), (0.84, 0.59), (0.25, 0.59)], _rq(0.75, 1.00, 0.165, 0.44)],
    "7": [_rq(0.00, 1.00, 0.835, 1.00), [(0.14, 0.00), (0.43, 0.00), (1.00, 0.835), (0.71, 0.835)]],
    "8": [_BOT_CAP, _TOP_CAP, _rq(0.00, 0.25, 0.57, 0.835), _rq(0.75, 1.00, 0.57, 0.835), _rq(0.10, 0.90, 0.43, 0.57), _rq(0.00, 0.25, 0.165, 0.43), _rq(0.75, 1.00, 0.165, 0.43)],
    "9": [_BOT_CAP, _TOP_CAP, _rq(0.75, 1.00, 0.165, 0.835), _rq(0.00, 0.25, 0.165, 0.28), [(0.16, 0.41), (0.75, 0.41), (0.75, 0.56), (0.00, 0.56)], _rq(0.00, 0.25, 0.56, 0.835)],
    "L": [_rq(0.00, 0.28, 0.165, 1.00), _rq(0.00, 1.00, 0.00, 0.165)],
    "C": [_BOT_CAP, _TOP_CAP, _rq(0.00, 0.26, 0.165, 0.835), _rq(0.74, 1.00, 0.72, 0.835), _rq(0.74, 1.00, 0.165, 0.28)],
    "R": [_rq(0.00, 0.26, 0.00, 1.00), [(0.26, 0.835), (1.00, 0.835), (0.80, 1.00), (0.26, 1.00)], _rq(0.74, 1.00, 0.57, 0.835), [(0.26, 0.43), (0.84, 0.43), (1.00, 0.57), (0.26, 0.57)], [(0.68, 0.00), (0.98, 0.00), (0.68, 0.43), (0.40, 0.43)]],
    "-": [_rq(0.10, 0.90, 0.41, 0.59)],
    "H": [_rq(0.00, 0.26, 0.00, 1.00), _rq(0.74, 1.00, 0.00, 1.00), _rq(0.26, 0.74, 0.42, 0.58)],
    "N": [_rq(0.00, 0.24, 0.00, 1.00), _rq(0.76, 1.00, 0.00, 1.00), [(0.00, 1.00), (0.24, 1.00), (1.00, 0.00), (0.76, 0.00)]],
    "S": [_BOT_CAP, _TOP_CAP, _rq(0.00, 0.25, 0.57, 0.835), _rq(0.75, 1.00, 0.165, 0.43), [(0.00, 0.57), (0.25, 0.43), (1.00, 0.43), (0.75, 0.57)]],
    "E": [_rq(0.00, 0.26, 0.00, 1.00), _rq(0.26, 1.00, 0.835, 1.00), _rq(0.26, 0.82, 0.42, 0.58), _rq(0.26, 1.00, 0.00, 0.165)],
    "W": [_rq(0.00, 0.22, 0.00, 1.00), _rq(0.78, 1.00, 0.00, 1.00), [(0.20, 0.00), (0.38, 0.00), (0.58, 0.68), (0.42, 0.68)], [(0.42, 0.68), (0.58, 0.68), (0.80, 0.00), (0.62, 0.00)]],
}


def emit_ground_sphps(
    bx: float,
    by: float,
    tx: float,
    ty: float,
    left_d: float,
    right_d: float,
    rwy_lbl: str,
    runway_polys_enu: list[list[tuple[float, float]]],
    placed_sphps: list[tuple[str, float, float]],
    ref_lat: float,
    ref_lon: float,
    icao: str,
    special_feats: list,
) -> None:
    """Emit ground-painted FAA AC 150/5340-1M Fig D-5 SPHPS polygons (border, red bg, Appendix B glyphs)."""
    chars = [ch for ch in rwy_lbl.upper() if ch in SPHPS_GLYPHS]
    if not chars:
        return
    # Local basis facing runway along `fwd = (tx, ty)`: `right = (ty, -tx)` satisfies right x fwd = +1
    fx, fy = tx, ty
    rx, ry = ty, -tx
    bar_len = left_d + right_d
    char_widths = [0.38 if ch == "1" else (0.34 if ch == "-" else 0.52) for ch in chars]
    gap_u = 0.16
    pad_u = 0.28
    pad_v = 0.19
    norm_w = sum(char_widths) + gap_u * max(0, len(chars) - 1) + 2.0 * pad_u
    norm_h = 1.0 + 2.0 * pad_v
    border_d = 0.38  # Dimension D: 15 in (0.38 m) black border, never reduced per Table D-1
    a_top = 2.75     # Hold-short bar center -> top of red box (~1.0m asphalt gap behind -1.38m Pattern A backing)

    target_h = 3.20 if bar_len >= 22.9 else (2.60 if bar_len >= 15.0 else 1.95)
    can_bilateral = bar_len >= 22.0 and left_d >= 7.5 and right_d >= 7.5
    chosen_specs: list[tuple[str, float, float]] = []  # (side, char_h, b_gap)
    if can_bilateral:
        min_avail = min(left_d, right_d)
        shared_b = 1.20 if min_avail >= 8.5 else 0.91
        shared_max_w = min_avail - shared_b - border_d - 0.25
        shared_h = min(target_h, shared_max_w / norm_w) if shared_max_w >= 2.2 else 0.0
        if shared_h >= 1.80:
            chosen_specs = [("L", shared_h, shared_b), ("R", shared_h, shared_b)]

    if not chosen_specs:
        single_candidates = [("R", right_d), ("L", left_d)] if (left_d < 5.5 and right_d > left_d + 1.5) else [("L", left_d)]
        for side, side_avail in single_candidates:
            b_gap = 1.20 if side_avail >= 8.5 else 0.78
            max_box_w = side_avail - b_gap - border_d - 0.20
            if max_box_w >= 2.2:
                chosen_h = max(1.05, min(target_h, max_box_w / norm_w))
                chosen_specs = [(side, chosen_h, b_gap)]
                break

    def to_ll(u: float, v: float) -> list[float]:
        ex = bx + rx * u + fx * v
        ey = by + ry * u + fy * v
        lon, lat = enu_to_ll(ex, ey, ref_lat, ref_lon)
        return [lon, lat]

    def rect_ll(u0: float, u1: float, v0: float, v1: float) -> list[list[float]]:
        p0 = to_ll(u0, v0)
        return [p0, to_ll(u1, v0), to_ll(u1, v1), to_ll(u0, v1), p0]

    for side, char_h, b_gap in chosen_specs:
        box_w = char_h * norm_w
        box_h = char_h * norm_h
        if side == "L":
            u_max = -b_gap
            u_min = u_max - box_w
        else:
            u_min = b_gap
            u_max = u_min + box_w
        v_max = -a_top
        v_min = v_max - box_h

        # Keep clear of runway pavement & avoid overlapping neighboring SPHPS boxes
        corners = [
            (bx + rx * cu + fx * cv, by + ry * cu + fy * cv)
            for cu in (u_min - border_d, u_max + border_d)
            for cv in (v_min - border_d, v_max + border_d)
        ]
        if any(point_in_any_poly(cx, cy, runway_polys_enu) for cx, cy in corners):
            continue
        uc, vc = 0.5 * (u_min + u_max), 0.5 * (v_min + v_max)
        mx, my = bx + rx * uc + fx * vc, by + ry * uc + fy * vc
        if any(math.hypot(mx - sx, my - sy) < max(4.2, box_w * 0.75) for _, sx, sy in placed_sphps):
            continue
        placed_sphps.append((rwy_lbl, mx, my))

        # 1. Black border backing (Dimension D = 0.38m)
        special_feats.append({
            "geometry": {"type": "Polygon", "coordinates": [rect_ll(u_min - border_d, u_max + border_d, v_min - border_d, v_max + border_d)]},
            "properties": {"kind": "sphps_border", "icao": icao, "label": rwy_lbl, "cs_text": "", "chart_only": 0},
        })
        # 2. Vivid FAA red background box
        special_feats.append({
            "geometry": {"type": "Polygon", "coordinates": [rect_ll(u_min, u_max, v_min, v_max)]},
            "properties": {"kind": "sphps_bg", "icao": icao, "label": rwy_lbl, "cs_text": "", "chart_only": 0},
        })
        # 3. White Appendix B vector glyph MultiPolygon
        glyph_polys: list[list[list[list[float]]]] = []
        cur_u = u_min + pad_u * char_h
        glyph_v0 = v_min + pad_v * char_h
        for ch, cw_norm in zip(chars, char_widths):
            cw = cw_norm * char_h
            for quad in SPHPS_GLYPHS[ch]:
                ring = [to_ll(cur_u + q[0] * cw, glyph_v0 + q[1] * char_h) for q in quad]
                ring.append(ring[0])
                glyph_polys.append([ring])
            cur_u += cw + gap_u * char_h
        if glyph_polys:
            special_feats.append({
                "geometry": {"type": "MultiPolygon", "coordinates": glyph_polys},
                "properties": {"kind": "sphps_glyph", "icao": icao, "label": rwy_lbl, "cs_text": "", "chart_only": 0},
            })


def point_in_poly(x: float, y: float, ring: list[tuple[float, float]]) -> bool:
    inside = False
    n = len(ring)
    j = n - 1
    for i in range(n):
        xi, yi = ring[i]
        xj, yj = ring[j]
        if ((yi > y) != (yj > y)) and (x < (xj - xi) * (y - yi) / ((yj - yi) or 1e-12) + xi):
            inside = not inside
        j = i
    return inside


def point_in_any_poly(x: float, y: float, polys: list[list[tuple[float, float]]]) -> bool:
    return any(point_in_poly(x, y, ring) for ring in polys)


def clip_polyline_inside_polys(
    pts: list[tuple[float, float]],
    polys: list[list[tuple[float, float]]],
) -> list[list[tuple[float, float]]]:
    """Clip a polyline so sub-runs strictly remain inside union of `polys` (+tiny fillet continuity)."""
    if not polys or len(pts) < 2:
        return [pts]
    # Compute bounding boxes once for fast rejection
    bboxes = []
    for ring in polys:
        xs = [p[0] for p in ring]
        ys = [p[1] for p in ring]
        bboxes.append((min(xs), max(xs), min(ys), max(ys), ring))

    def inside_any(x: float, y: float) -> bool:
        for x0, x1, y0, y1, ring in bboxes:
            if x0 <= x <= x1 and y0 <= y <= y1 and point_in_poly(x, y, ring):
                return True
        return False

    runs: list[list[tuple[float, float]]] = []
    cur: list[tuple[float, float]] = []
    for i in range(len(pts) - 1):
        a, b = pts[i], pts[i + 1]
        ts = {0.0, 1.0}
        for x0, x1, y0, y1, ring in bboxes:
            sx0, sx1 = min(a[0], b[0]), max(a[0], b[0])
            sy0, sy1 = min(a[1], b[1]), max(a[1], b[1])
            if sx1 < x0 or sx0 > x1 or sy1 < y0 or sy0 > y1:
                continue
            for j in range(len(ring)):
                res = seg_intersect_params(a, b, ring[j], ring[(j + 1) % len(ring)])
                if res is not None:
                    ts.add(res[0])
        ordered = sorted(ts)
        for k in range(len(ordered) - 1):
            t0, t1 = ordered[k], ordered[k + 1]
            if t1 - t0 < 1e-4:
                continue
            tm = 0.5 * (t0 + t1)
            mx = a[0] + (b[0] - a[0]) * tm
            my = a[1] + (b[1] - a[1]) * tm
            if inside_any(mx, my):
                p0 = (a[0] + (b[0] - a[0]) * t0, a[1] + (b[1] - a[1]) * t0)
                p1 = (a[0] + (b[0] - a[0]) * t1, a[1] + (b[1] - a[1]) * t1)
                if not cur or math.hypot(cur[-1][0] - p0[0], cur[-1][1] - p0[1]) > 1.5:
                    if len(cur) >= 2:
                        runs.append(cur)
                    cur = [p0, p1]
                else:
                    cur.append(p1)
            elif len(cur) >= 2:
                runs.append(cur)
                cur = []
            else:
                cur = []
    if len(cur) >= 2:
        runs.append(cur)
    return runs


def seg_intersect_params(
    p1: tuple[float, float],
    p2: tuple[float, float],
    p3: tuple[float, float],
    p4: tuple[float, float],
) -> tuple[float, float] | None:
    dx1, dy1 = p2[0] - p1[0], p2[1] - p1[1]
    dx2, dy2 = p4[0] - p3[0], p4[1] - p3[1]
    denom = dx1 * dy2 - dy1 * dx2
    if abs(denom) < 1e-9:
        return None
    dx3, dy3 = p3[0] - p1[0], p3[1] - p1[1]
    t = (dx3 * dy2 - dy3 * dx2) / denom
    u = (dx3 * dy1 - dy3 * dx1) / denom
    if 0.0 <= t <= 1.0 and 0.0 <= u <= 1.0:
        return t, u
    return None


def oriented_rect_enu(
    cx: float,
    cy: float,
    ux: float,
    uy: float,
    half_len: float,
    half_wid: float,
) -> list[tuple[float, float]]:
    nx, ny = -uy, ux
    return [
        (cx - ux * half_len - nx * half_wid, cy - uy * half_len - ny * half_wid),
        (cx + ux * half_len - nx * half_wid, cy + uy * half_len - ny * half_wid),
        (cx + ux * half_len + nx * half_wid, cy + uy * half_len + ny * half_wid),
        (cx - ux * half_len + nx * half_wid, cy - uy * half_len + ny * half_wid),
    ]


def rect_to_geojson_poly(pts_enu: list[tuple[float, float]], ref_lat: float, ref_lon: float) -> dict:
    ring = [list(enu_to_ll(x, y, ref_lat, ref_lon)) for x, y in pts_enu]
    ring.append(ring[0])
    return {"type": "Polygon", "coordinates": [ring]}


def normalize_rwy_label(raw: str) -> str:
    tokens = [t.strip().upper().lstrip("0") or "0" for t in re.split(r"[,/ -]+", raw) if t.strip()]
    seen = []
    for t in tokens:
        if t not in seen:
            seen.append(t)
    return "-".join(seen[:2]) if len(seen) >= 2 else (seen[0] if seen else "RWY")


def poly_interior_point(
    ring: list[tuple[float, float]],
    holes: list[list[tuple[float, float]]] | None = None,
) -> tuple[float, float] | None:
    if len(ring) < 3:
        return None
    holes = holes or []

    def inside(x: float, y: float) -> bool:
        return point_in_poly(x, y, ring) and not any(point_in_poly(x, y, h) for h in holes)

    cx = sum(p[0] for p in ring) / len(ring)
    cy = sum(p[1] for p in ring) / len(ring)
    area2, sx, sy = 0.0, 0.0, 0.0
    for i in range(len(ring)):
        x0, y0 = ring[i]
        x1, y1 = ring[(i + 1) % len(ring)]
        cross = x0 * y1 - x1 * y0
        area2 += cross
        sx += (x0 + x1) * cross
        sy += (y0 + y1) * cross
    if abs(area2) > 1e-6:
        cx, cy = sx / (3.0 * area2), sy / (3.0 * area2)
    if inside(cx, cy):
        return (cx, cy)

    ys = [p[1] for p in ring]
    y_min, y_max = min(ys), max(ys)
    best, best_span = None, -1.0
    for k in range(1, 10):
        sy_k = y_min + (y_max - y_min) * (k / 10.0)
        xs = []
        for poly in [ring] + holes:
            n = len(poly)
            for i in range(n):
                x0, y0 = poly[i]
                x1, y1 = poly[(i + 1) % n]
                if (y0 <= sy_k < y1) or (y1 <= sy_k < y0):
                    xs.append(x0 + (sy_k - y0) * (x1 - x0) / (y1 - y0))
        xs.sort()
        for idx in range(0, len(xs) - 1, 2):
            span = xs[idx + 1] - xs[idx]
            xm = 0.5 * (xs[idx] + xs[idx + 1])
            if span > best_span and inside(xm, sy_k):
                best_span = span
                best = (xm, sy_k)
    return best


def offset_polyline(pts: list[tuple[float, float]], offset_m: float) -> list[tuple[float, float]]:
    out = []
    n = len(pts)
    for i, (px, py) in enumerate(pts):
        n0x, n0y, has0 = 0.0, 0.0, False
        n1x, n1y, has1 = 0.0, 0.0, False
        if i > 0:
            dx, dy = px - pts[i - 1][0], py - pts[i - 1][1]
            L = math.hypot(dx, dy)
            if L > 1e-4:
                n0x, n0y, has0 = -dy / L, dx / L, True
        if i + 1 < n:
            dx, dy = pts[i + 1][0] - px, pts[i + 1][1] - py
            L = math.hypot(dx, dy)
            if L > 1e-4:
                n1x, n1y, has1 = -dy / L, dx / L, True
        nx_acc = (n0x if has0 else 0.0) + (n1x if has1 else 0.0)
        ny_acc = (n0y if has0 else 0.0) + (n1y if has1 else 0.0)
        nL = math.hypot(nx_acc, ny_acc)
        if nL < 1e-6:
            out.append((px, py))
        else:
            ux, uy = nx_acc / nL, ny_acc / nL
            miter = 1.0
            if has0 and has1:
                dot = max(0.55, ux * n0x + uy * n0y)
                miter = min(1.65, 1.0 / dot)
            out.append((px + ux * offset_m * miter, py + uy * offset_m * miter))
    return out


def sample_dashed_lines_along(
    pts: list[tuple[float, float]],
    offset_m: float,
    dash_m: float,
    gap_m: float,
    ref_lat: float,
    ref_lon: float,
) -> list[list[list[float]]]:
    shifted = offset_polyline(pts, offset_m) if abs(offset_m) > 1e-4 else pts
    if len(shifted) < 2:
        return []
    cum = [0.0]
    for i in range(len(shifted) - 1):
        cum.append(cum[-1] + math.hypot(shifted[i + 1][0] - shifted[i][0], shifted[i + 1][1] - shifted[i][1]))
    total = cum[-1]
    if total < 0.8:
        return []

    def interp(s: float) -> tuple[float, float]:
        s = max(0.0, min(total, s))
        for idx in range(len(shifted) - 1):
            if s <= cum[idx + 1] or idx == len(shifted) - 2:
                span = max(cum[idx + 1] - cum[idx], 1e-6)
                t = (s - cum[idx]) / span
                return (
                    shifted[idx][0] + (shifted[idx + 1][0] - shifted[idx][0]) * t,
                    shifted[idx][1] + (shifted[idx + 1][1] - shifted[idx][1]) * t,
                )
        return shifted[-1]

    strokes = []
    pos = 0.25 if total > 2.5 else 0.0
    step = dash_m + gap_m
    while pos + 0.35 <= total:
        s0 = pos
        s1 = min(total, pos + dash_m)
        if s1 - s0 >= 0.4:
            sub = [interp(s0)]
            for idx in range(1, len(shifted) - 1):
                if s0 < cum[idx] < s1:
                    sub.append(shifted[idx])
            sub.append(interp(s1))
            strokes.append([list(enu_to_ll(p[0], p[1], ref_lat, ref_lon)) for p in sub])
        pos += step
    return strokes


def densify_polyline_enu(pts: list[tuple[float, float]], max_step_m: float = 5.0) -> list[tuple[float, float]]:
    if len(pts) < 2:
        return pts
    out = [pts[0]]
    for i in range(len(pts) - 1):
        ax, ay = pts[i]
        bx, by = pts[i + 1]
        d = math.hypot(bx - ax, by - ay)
        if d > max_step_m:
            steps = int(math.ceil(d / max_step_m))
            for k in range(1, steps):
                t = k / steps
                out.append((ax + (bx - ax) * t, ay + (by - ay) * t))
        out.append((bx, by))
    return out


def extract_subpolyline(pts: list[tuple[float, float]], start_idx: int, step_dir: int, max_len_m: float) -> list[tuple[float, float]]:
    """Trace `max_len_m` along `pts` starting at `start_idx` in direction `step_dir` (+1 or -1)."""
    out = [pts[start_idx]]
    acc = 0.0
    idx = start_idx
    while 0 <= idx + step_dir < len(pts):
        nxt = pts[idx + step_dir]
        cur = pts[idx]
        seg_d = math.hypot(nxt[0] - cur[0], nxt[1] - cur[1])
        if seg_d < 1e-4:
            idx += step_dir
            continue
        if acc + seg_d >= max_len_m:
            t = (max_len_m - acc) / seg_d
            out.append((cur[0] + (nxt[0] - cur[0]) * t, cur[1] + (nxt[1] - cur[1]) * t))
            break
        out.append(nxt)
        acc += seg_d
        idx += step_dir
    return out


def emit_pattern_a_polyline(
    pts: list[tuple[float, float]],
    n_to_rwy: tuple[float, float],
    ref_lat: float,
    ref_lon: float,
    icao: str,
    rwy_label: str,
    on_runway: int,
    enhanced: bool,
    out_lines: list,
    special_feats: list,
    svs_holds: list,
) -> None:
    dx, dy = pts[-1][0] - pts[0][0], pts[-1][1] - pts[0][1]
    L = math.hypot(dx, dy)
    if L < 2.0:
        return
    left_nx, left_ny = -dy / L, dx / L
    if left_nx * n_to_rwy[0] + left_ny * n_to_rwy[1] < 0.0:
        pts = list(reversed(pts))
        dx, dy = -dx, -dy
        left_nx, left_ny = -left_nx, -left_ny

    # Mid-zoom strokes (z13.5..14.8)
    back_ll = [list(enu_to_ll(p[0], p[1], ref_lat, ref_lon)) for p in offset_polyline(pts, 0.02)]
    out_lines.append({
        "geometry": {"type": "LineString", "coordinates": back_ll},
        "properties": {"kind": "hold_short_backing", "icao": icao, "freq": rwy_label, "on_runway": on_runway, "chart_only": 0},
    })
    for off_m in (-0.95, -0.31):
        s_ll = [list(enu_to_ll(p[0], p[1], ref_lat, ref_lon)) for p in offset_polyline(pts, off_m)]
        out_lines.append({
            "geometry": {"type": "LineString", "coordinates": s_ll},
            "properties": {"kind": "hold_short_solid", "icao": icao, "freq": rwy_label, "on_runway": on_runway, "chart_only": 0},
        })
    dash_strokes = []
    for off_m in (0.33, 0.97):
        dash_strokes.extend(sample_dashed_lines_along(pts, off_m, 1.2, 1.0, ref_lat, ref_lon))
    if dash_strokes:
        out_lines.append({
            "geometry": {"type": "MultiLineString", "coordinates": dash_strokes},
            "properties": {"kind": "hold_short_dash", "icao": icao, "freq": rwy_label, "on_runway": on_runway, "chart_only": 0},
        })

    # High-zoom true-geometry FAA AIM 2-3-5 Pattern A polygons (2 solid + 2 aligned dashed, crisp black gaps)
    ux, uy = dx / L, dy / L
    p0x, p0y = pts[0]

    def bar_rect(s0: float, s1: float, n0: float, n1: float) -> list[list[float]]:
        corners = [
            enu_to_ll(p0x + ux * s0 + left_nx * n0, p0y + uy * s0 + left_ny * n0, ref_lat, ref_lon),
            enu_to_ll(p0x + ux * s1 + left_nx * n0, p0y + uy * s1 + left_ny * n0, ref_lat, ref_lon),
            enu_to_ll(p0x + ux * s1 + left_nx * n1, p0y + uy * s1 + left_ny * n1, ref_lat, ref_lon),
            enu_to_ll(p0x + ux * s0 + left_nx * n1, p0y + uy * s0 + left_ny * n1, ref_lat, ref_lon),
        ]
        ring = [[pt[0], pt[1]] for pt in corners]
        ring.append(ring[0])
        return ring

    special_feats.append({
        "geometry": {"type": "Polygon", "coordinates": [bar_rect(0.0, L, -1.38, 1.38)]},
        "properties": {"kind": "hold_short_backing_poly", "icao": icao, "label": rwy_label, "cs_text": "", "chart_only": 0},
    })
    solid_polys = [[bar_rect(0.0, L, -1.12, -0.78)], [bar_rect(0.0, L, -0.48, -0.14)]]
    special_feats.append({
        "geometry": {"type": "MultiPolygon", "coordinates": solid_polys},
        "properties": {"kind": "hold_short_solid_poly", "icao": icao, "label": rwy_label, "cs_text": "", "chart_only": 0},
    })
    dash_polys = []
    pos = 0.20 if L > 2.4 else 0.0
    while pos + 0.45 <= L - 0.10:
        s0, s1 = pos, min(L - 0.10, pos + 1.20)
        if s1 - s0 >= 0.45:
            dash_polys.append([bar_rect(s0, s1, 0.16, 0.50)])
            dash_polys.append([bar_rect(s0, s1, 0.80, 1.14)])
        pos += 2.20
    if dash_polys:
        special_feats.append({
            "geometry": {"type": "MultiPolygon", "coordinates": dash_polys},
            "properties": {"kind": "hold_short_dash_poly", "icao": icao, "label": rwy_label, "cs_text": "", "chart_only": 0},
        })

    p0_ll = enu_to_ll(pts[0][0], pts[0][1], ref_lat, ref_lon)
    p1_ll = enu_to_ll(pts[-1][0], pts[-1][1], ref_lat, ref_lon)
    mx, my = 0.5 * (pts[0][0] + pts[-1][0]), 0.5 * (pts[0][1] + pts[-1][1])
    fwd_ll = enu_to_ll(mx + n_to_rwy[0] * 10.0, my + n_to_rwy[1] * 10.0, ref_lat, ref_lon)
    svs_holds.append({
        "lat0": p0_ll[1], "lon0": p0_ll[0],
        "lat1": p1_ll[1], "lon1": p1_ll[0],
        "fwd_lat": fwd_ll[1], "fwd_lon": fwd_ll[0],
        "rwy": rwy_label,
        "on_runway": bool(on_runway),
        "enhanced": bool(enhanced),
        "sphps": not bool(on_runway),
    })


def shorten_stand_label(raw: str) -> str:
    s = raw.strip()
    s = re.sub(r"\s*\([^)]*\)", "", s).strip()
    for prefix in ("Gate ", "Stand ", "Ramp ", "Pad ", "Spot ", "Bay ", "Cargo ", "Terminal "):
        if s.startswith(prefix) and len(s) > len(prefix):
            tail = s[len(prefix):].strip()
            if len(tail) <= 10:
                return tail
    return s[:12]


def extend_taxiway_runway_stubs_enu(
    pts: list[tuple[float, float]],
    runway_axes_enu: list[dict],
) -> list[tuple[float, float]]:
    """Extend short dead-end taxiway centerlines that stop just outside a runway centerline."""
    if len(pts) < 2 or not runway_axes_enu:
        return pts
    out = list(pts)
    for is_start in (True, False):
        p_tip = out[0] if is_start else out[-1]
        p_adj = out[1] if is_start else out[-2]
        vx, vy = p_tip[0] - p_adj[0], p_tip[1] - p_adj[1]
        v_len = math.hypot(vx, vy)
        if v_len < 1.0:
            continue
        ux, uy = vx / v_len, vy / v_len
        best_ext = None
        best_d = 1e9
        for ax in runway_axes_enu:
            adx, ady = ax["p2"][0] - ax["p1"][0], ax["p2"][1] - ax["p1"][1]
            al2 = adx * adx + ady * ady
            if al2 < 1.0:
                continue
            t = ((p_tip[0] - ax["p1"][0]) * adx + (p_tip[1] - ax["p1"][1]) * ady) / al2
            if not (0.01 <= t <= 0.99):
                continue
            px, py = ax["p1"][0] + adx * t, ax["p1"][1] + ady * t
            d_cen = math.hypot(px - p_tip[0], py - p_tip[1])
            if ax["w"] * 0.5 - 2.0 < d_cen <= ax["w"] * 0.5 + 32.0:
                fwd_dot = ((px - p_tip[0]) * ux + (py - p_tip[1]) * uy) / max(1e-6, d_cen)
                if fwd_dot > 0.35 and d_cen < best_d:
                    best_d = d_cen
                    best_ext = (px, py)
        if best_ext is not None:
            if is_start:
                out.insert(0, best_ext)
            else:
                out.append(best_ext)
    return out


def _clip_single_runway_crossing_enu(
    pts: list[tuple[float, float]],
    ax: dict,
) -> list[list[tuple[float, float]]]:
    """Clip straight-through crossings & perpendicular stubs against one runway rectangle,
    while preserving curved lead-on / lead-off / high-speed exit centerlines (FAA AC 150/5340-1M §4.3)."""
    if len(pts) < 2:
        return [pts] if len(pts) >= 2 else []
    p1x, p1y = ax["p1"]
    ux, uy = ax["ux"], ax["uy"]
    rlen = ax["len"]
    hw = ax["w"] * 0.5

    def to_st(px: float, py: float) -> tuple[float, float]:
        dx, dy = px - p1x, py - p1y
        return (dx * ux + dy * uy, -dx * uy + dy * ux)

    pieces: list[tuple[bool, list[tuple[float, float]], list[tuple[float, float]]]] = []
    for i in range(len(pts) - 1):
        ax_, ay_ = pts[i]
        bx_, by_ = pts[i + 1]
        if math.hypot(bx_ - ax_, by_ - ay_) < 1e-6:
            continue
        sa, ta = to_st(ax_, ay_)
        sb, tb = to_st(bx_, by_)
        ds, dt = sb - sa, tb - ta
        u0, u1 = 0.0, 1.0
        intersects = True
        for p_v, q_v in ((-ds, sa), (ds, rlen - sa), (-dt, ta + hw), (dt, hw - ta)):
            if abs(p_v) < 1e-12:
                if q_v < 0.0:
                    intersects = False
                    break
            else:
                r_v = q_v / p_v
                if p_v < 0.0:
                    if r_v > u1:
                        intersects = False
                        break
                    if r_v > u0:
                        u0 = r_v
                else:
                    if r_v < u0:
                        intersects = False
                        break
                    if r_v < u1:
                        u1 = r_v
        if not intersects or u1 - u0 <= 1e-6:
            splits = [(0.0, 1.0, False)]
        else:
            splits = []
            if u0 > 1e-6:
                splits.append((0.0, u0, False))
            splits.append((u0, u1, True))
            if u1 < 1.0 - 1e-6:
                splits.append((u1, 1.0, False))

        for ua, ub, is_in in splits:
            qa = pts[i] if ua <= 0.0 else (ax_ + ua * (bx_ - ax_), ay_ + ua * (by_ - ay_))
            qb = pts[i + 1] if ub >= 1.0 else (ax_ + ub * (bx_ - ax_), ay_ + ub * (by_ - ay_))
            if math.hypot(qb[0] - qa[0], qb[1] - qa[1]) < 1e-5:
                continue
            sta = to_st(qa[0], qa[1])
            stb = to_st(qb[0], qb[1])
            if pieces and pieces[-1][0] == is_in and math.hypot(pieces[-1][1][-1][0] - qa[0], pieces[-1][1][-1][1] - qa[1]) < 0.05:
                pieces[-1][1].append(qb)
                pieces[-1][2].append(stb)
            else:
                pieces.append((is_in, [qa, qb], [sta, stb]))

    if not pieces:
        return []

    kept: list[list[tuple[float, float]]] = []
    for idx, (is_in, run_pts, run_st) in enumerate(pieces):
        if not is_in:
            kept.append(run_pts)
            continue
        has_prev = idx > 0 and not pieces[idx - 1][0]
        has_next = idx + 1 < len(pieces) and not pieces[idx + 1][0]
        t_start, t_end = run_st[0][1], run_st[-1][1]
        angs: list[float] = []
        for k in range(len(run_pts) - 1):
            sdx = run_pts[k + 1][0] - run_pts[k][0]
            sdy = run_pts[k + 1][1] - run_pts[k][1]
            sl = math.hypot(sdx, sdy)
            if sl >= 0.5:
                dot = min(1.0, abs((sdx / sl) * ux + (sdy / sl) * uy))
                angs.append(math.degrees(math.acos(dot)))
        if not angs:
            sdx = run_pts[-1][0] - run_pts[0][0]
            sdy = run_pts[-1][1] - run_pts[0][1]
            sl = math.hypot(sdx, sdy)
            if sl >= 0.2:
                dot = min(1.0, abs((sdx / sl) * ux + (sdy / sl) * uy))
                angs.append(math.degrees(math.acos(dot)))
        min_ang = min(angs) if angs else 90.0

        drop = False
        if has_prev and has_next:
            if t_start * t_end < 0.0 or min_ang >= 45.0:
                drop = True
        elif has_prev != has_next:
            if min_ang >= 45.0:
                drop = True
        else:
            if min_ang >= 45.0 or (t_start * t_end < 0.0 and abs(t_start) >= hw - 3.0 and abs(t_end) >= hw - 3.0):
                drop = True

        if not drop:
            kept.append(run_pts)

    merged: list[list[tuple[float, float]]] = []
    for seg in kept:
        if len(seg) < 2:
            continue
        if merged and math.hypot(merged[-1][-1][0] - seg[0][0], merged[-1][-1][1] - seg[0][1]) < 0.05:
            merged[-1].extend(seg[1:])
        else:
            merged.append(list(seg))
    return merged


def clip_runway_crossings_enu(
    pts: list[tuple[float, float]],
    runway_axes_enu: list[dict],
) -> list[list[tuple[float, float]]]:
    """Clip straight runway-crossing taxiway centerlines across all runway axes."""
    if len(pts) < 2 or not runway_axes_enu:
        return [pts] if len(pts) >= 2 else []
    runs = [pts]
    for ax in runway_axes_enu:
        next_runs: list[list[tuple[float, float]]] = []
        for r_pts in runs:
            next_runs.extend(_clip_single_runway_crossing_enu(r_pts, ax))
        runs = next_runs
        if not runs:
            break
    return runs


def sample_polyline_at(pts: list[tuple[float, float]], target_s: float) -> tuple[float, float]:
    """Return interpolated `(x, y)` at arc-length `target_s` along ENU polyline."""
    if not pts:
        return (0.0, 0.0)
    if target_s <= 0.0 or len(pts) == 1:
        return pts[0]
    acc = 0.0
    for i in range(len(pts) - 1):
        seg = math.hypot(pts[i + 1][0] - pts[i][0], pts[i + 1][1] - pts[i][1])
        if acc + seg >= target_s and seg > 1e-6:
            frac = (target_s - acc) / seg
            return (
                pts[i][0] + (pts[i + 1][0] - pts[i][0]) * frac,
                pts[i][1] + (pts[i + 1][1] - pts[i][1]) * frac,
            )
        acc += seg
    return pts[-1]


def emit_ils_ladder_marking(
    bar_enu: list[tuple[float, float]],
    ref_lat: float,
    ref_lon: float,
    icao: str,
    marking_lines: list,
    special_feats: list,
) -> None:
    """Emit FAA AIM FIG 2-3-16 Detail 2 ILS Critical Area Holding Position ladder."""
    p0, p1 = bar_enu[0], bar_enu[1]
    dx, dy = p1[0] - p0[0], p1[1] - p0[1]
    bar_len = math.hypot(dx, dy)
    if bar_len < 3.0:
        return
    lx, ly = dx / bar_len, dy / bar_len
    tx, ty = ly, -lx

    def _ar_quad(s0: float, s1: float, d0: float, d1: float) -> list[list[float]]:
        pts = [
            enu_to_ll(p0[0] + lx * s0 + tx * d0, p0[1] + ly * s0 + ty * d0, ref_lat, ref_lon),
            enu_to_ll(p0[0] + lx * s1 + tx * d0, p0[1] + ly * s1 + ty * d0, ref_lat, ref_lon),
            enu_to_ll(p0[0] + lx * s1 + tx * d1, p0[1] + ly * s1 + ty * d1, ref_lat, ref_lon),
            enu_to_ll(p0[0] + lx * s0 + tx * d1, p0[1] + ly * s0 + ty * d1, ref_lat, ref_lon),
        ]
        ring = [[pt[0], pt[1]] for pt in pts]
        ring.append(ring[0])
        return ring

    marking_lines.append({
        "geometry": {"type": "LineString", "coordinates": [list(enu_to_ll(p0[0], p0[1], ref_lat, ref_lon)), list(enu_to_ll(p1[0], p1[1], ref_lat, ref_lon))]},
        "properties": {"kind": "ils_hold_line", "icao": icao, "freq": "", "on_runway": 0, "chart_only": 0},
    })
    special_feats.append({
        "geometry": {"type": "Polygon", "coordinates": [_ar_quad(0.0, bar_len, -0.78, 0.78)]},
        "properties": {"kind": "ils_hold_backing_poly", "icao": icao, "label": "", "cs_text": "", "chart_only": 0},
    })
    for d0, d1 in ((-0.56, -0.28), (0.28, 0.56)):
        special_feats.append({
            "geometry": {"type": "Polygon", "coordinates": [_ar_quad(0.0, bar_len, d0, d1)]},
            "properties": {"kind": "ils_hold_yellow_poly", "icao": icao, "label": "", "cs_text": "", "chart_only": 0},
        })
    # Paired cross rungs every 3.05 m (10 ft) across width of taxiway
    pair_x = 0.90
    while pair_x + 0.82 <= bar_len - 0.30:
        for rx0, rx1 in ((pair_x, pair_x + 0.26), (pair_x + 0.56, pair_x + 0.82)):
            special_feats.append({
                "geometry": {"type": "Polygon", "coordinates": [_ar_quad(rx0, rx1, -0.32, 0.32)]},
                "properties": {"kind": "ils_hold_yellow_poly", "icao": icao, "label": "", "cs_text": "", "chart_only": 0},
            })
        pair_x += 3.05


def process_airport(
    icao: str,
    faa_by_icao: dict,
    ov_conn: sqlite3.Connection,
    nasr_rwys: dict,
    nasr_freqs: dict,
    nasr_coords: dict,
    nasr_meta: dict,
    nasr_ils: dict,
    overrides: dict,
) -> dict:
    pavement_feats = []
    marking_lines = []
    special_feats = []
    stand_feats = []
    label_feats = []
    svs_stopways = []
    svs_holds = []

    # Determine tangent reference origin & airport query bounding box
    sample_pts: list[tuple[float, float]] = []
    if icao in nasr_coords:
        sample_pts.append(nasr_coords[icao])
    for rinfo in (nasr_rwys.get(icao) or {}).values():
        for ll in rinfo["ends"].values():
            sample_pts.append(ll)
    for lyr in ("AM_Runway", "AM_Taxiway", "AM_Apron", "AM_Hotspot", "AM_Stopway"):
        for f in faa_by_icao.get(lyr, {}).get(icao, []):
            g = f["geometry"]
            ring = g["coordinates"][0] if g["type"] == "Polygon" else g["coordinates"][0][0]
            for pt in ring[::max(1, len(ring) // 4)]:
                sample_pts.append((pt[1], pt[0]))

    if not sample_pts:
        return {"pavement": [], "marking_lines": [], "special": [], "stands": [], "labels": [], "svs": None, "runway_polys_ll": []}

    lats = [p[0] for p in sample_pts]
    lons = [p[1] for p in sample_pts]
    ref_lat = sum(lats) / len(lats)
    ref_lon = sum(lons) / len(lons)
    margin_lat = 0.014
    margin_lon = 0.018
    q_bbox = (min(lons) - margin_lon, min(lats) - margin_lat, max(lons) + margin_lon, max(lats) + margin_lat)
    ov_feats = query_overture_bbox(ov_conn, q_bbox)

    # 1. Authoritative FAA Runway Polygons & Axes (AM_Runway + NASR)
    runway_polys_enu: list[list[tuple[float, float]]] = []
    runway_axes_enu: list[dict] = []

    for f in faa_by_icao.get("AM_Runway", {}).get(icao, []):
        g = f["geometry"]
        polys = [g["coordinates"]] if g["type"] == "Polygon" else g["coordinates"]
        for poly in polys:
            ring = [ll_to_enu(pt[1], pt[0], ref_lat, ref_lon) for pt in poly[0]]
            if len(ring) >= 3:
                runway_polys_enu.append(ring)

    for rname, rinfo in (nasr_rwys.get(icao) or {}).items():
        ends = list(rinfo["ends"].items())
        if len(ends) < 2:
            continue
        end1, (lat1, lon1) = ends[0]
        end2, (lat2, lon2) = ends[1]
        p1 = ll_to_enu(lat1, lon1, ref_lat, ref_lon)
        p2 = ll_to_enu(lat2, lon2, ref_lat, ref_lon)
        dx, dy = p2[0] - p1[0], p2[1] - p1[1]
        length = math.hypot(dx, dy)
        if length < 50.0:
            continue
        ux, uy = dx / length, dy / length
        w_m = max(rinfo["width_m"], 22.0)
        rect = oriented_rect_enu(0.5 * (p1[0] + p2[0]), 0.5 * (p1[1] + p2[1]), ux, uy, length * 0.5 + 2.0, w_m * 0.5 + 2.5)
        runway_polys_enu.append(rect)
        disp_map = rinfo.get("disp") or {}
        runway_axes_enu.append({
            "name": rname,
            "p1": p1, "p2": p2, "ux": ux, "uy": uy, "len": length, "w": w_m,
            "end1": end1.upper(), "end2": end2.upper(),
            "disp1_m": float(disp_map.get(end1, 0.0)), "disp2_m": float(disp_map.get(end2, 0.0)),
        })

    # 2. Authoritative FAA Pavement + Stopways/Blastpads + Filled FAA AC 150/5340-1M Chevrons
    faa_twy_polys_enu: list[list[tuple[float, float]]] = []
    faa_primary_twy_polys_enu: list[list[tuple[float, float]]] = []
    faa_apron_polys_enu: list[list[tuple[float, float]]] = []
    ov_apron_polys_enu: list[list[tuple[float, float]]] = []
    fallback_twy_polys_enu: list[list[tuple[float, float]]] = []
    faa_bldg_pts_enu: list[tuple[float, float]] = []

    def add_faa_polys(layer_name: str, kind_fn, record_rings: list | None = None, record_primary_twy: bool = False):
        for feat in faa_by_icao.get(layer_name, {}).get(icao, []):
            props = feat.get("properties") or {}
            kind = kind_fn(props)
            if not kind:
                continue
            name = str(props.get("DESIGNATOR") or props.get("RWY_END") or props.get("HOT_ID") or "").strip()
            pavement_feats.append({
                "geometry": feat["geometry"],
                "properties": {
                    "kind": kind,
                    "icao": icao,
                    "name": "" if name == "UNK" else name,
                    "surface": str(props.get("SURFACE") or ""),
                    "chart_only": 0,
                },
            })
            g = feat["geometry"]
            polys = [g["coordinates"]] if g["type"] == "Polygon" else g["coordinates"]
            is_prim_twy = record_primary_twy and bool(name) and name != "UNK" and "_" not in name and len(name) <= 3
            if record_rings is not None or is_prim_twy:
                for poly in polys:
                    if poly and poly[0]:
                        ring_enu = [ll_to_enu(pt[1], pt[0], ref_lat, ref_lon) for pt in poly[0]]
                        if record_rings is not None:
                            record_rings.append(ring_enu)
                        if is_prim_twy:
                            faa_primary_twy_polys_enu.append(ring_enu)
            if kind in ("stopway", "emas", "blastpad"):
                ring = polys[0][0] if polys and polys[0] else []
                if ring:
                    svs_stopways.append({"kind": kind, "ring": [[pt[0], pt[1]] for pt in ring]})

    has_faa_apron = bool(faa_by_icao.get("AM_Apron", {}).get(icao))
    has_faa_twy = bool(faa_by_icao.get("AM_Taxiway", {}).get(icao))
    add_faa_polys("AM_Apron", lambda _: "apron", faa_apron_polys_enu)
    add_faa_polys("AM_Taxiway", lambda _: "taxiway", faa_twy_polys_enu, record_primary_twy=True)
    add_faa_polys("AM_Building", lambda _: "building", None)
    for feat in faa_by_icao.get("AM_Building", {}).get(icao, []):
        g = feat["geometry"]
        polys = [g["coordinates"]] if g["type"] == "Polygon" else g["coordinates"]
        for poly in polys:
            if poly and poly[0]:
                for pt in poly[0][::max(1, len(poly[0]) // 8)]:
                    faa_bldg_pts_enu.append(ll_to_enu(pt[1], pt[0], ref_lat, ref_lon))
    add_faa_polys("AM_Special_Movement", lambda p: "island" if str(p.get("MOVE_TYPE")) == "03" else None)
    add_faa_polys("AM_Stopway", lambda p: {"01": "stopway", "02": "emas", "03": "blastpad"}.get(str(p.get("STP_TYPE")), "stopway"))

    # Crisp FAA AIM §2-3-3 (FIG 2-3-6 / FIG 2-3-7) & AC 150/5340-1M §2.10 / Fig A-9 Chevrons & Demarcation Bars
    stopway_groups: dict[tuple[int, int], list[dict]] = {}
    for feat in faa_by_icao.get("AM_Stopway", {}).get(icao, []):
        g = feat["geometry"]
        polys = [g["coordinates"]] if g["type"] == "Polygon" else g["coordinates"]
        for poly in polys:
            ring_enu = [ll_to_enu(pt[1], pt[0], ref_lat, ref_lon) for pt in poly[0]]
            if len(ring_enu) < 4 or not runway_axes_enu:
                continue
            cx = sum(p[0] for p in ring_enu) / len(ring_enu)
            cy = sum(p[1] for p in ring_enu) / len(ring_enu)
            best_end = None
            best_d = 450.0
            for ax_idx, ax in enumerate(runway_axes_enu):
                # `fwd` points INTO the runway from each threshold end
                for end_slot, end_pt, fwd_dir, disp_m in (
                    (0, ax["p1"], (ax["ux"], ax["uy"]), ax.get("disp1_m", 0.0)),
                    (1, ax["p2"], (-ax["ux"], -ax["uy"]), ax.get("disp2_m", 0.0)),
                ):
                    d = math.hypot(cx - end_pt[0], cy - end_pt[1])
                    if d < best_d:
                        best_d = d
                        best_end = (ax_idx, end_slot, end_pt, fwd_dir, disp_m)
            if best_end is None:
                continue
            ax_idx, end_slot, end_pt, (fx, fy), disp_m = best_end
            rx, ry = fy, -fx
            ring_ar = [((p[0] - end_pt[0]) * fx + (p[1] - end_pt[1]) * fy, (p[0] - end_pt[0]) * rx + (p[1] - end_pt[1]) * ry) for p in ring_enu]
            min_a = min(p[0] for p in ring_ar)
            max_a = max(p[0] for p in ring_ar)
            min_r = min(p[1] for p in ring_ar)
            max_r = max(p[1] for p in ring_ar)
            if max_a - min_a < 8.0 or max_r - min_r < 8.0:
                continue
            stopway_groups.setdefault((ax_idx, end_slot), []).append({
                "end_pt": end_pt, "fx": fx, "fy": fy, "rx": rx, "ry": ry, "disp_m": disp_m,
                "ring_enu": ring_enu, "ring_ar": ring_ar,
                "min_a": min_a, "max_a": max_a, "min_r": min_r, "max_r": max_r,
            })

    def _poly_edge_dist_2d(px: float, py: float, poly_ar: list[tuple[float, float]]) -> float:
        best_d2 = 1e18
        for k in range(len(poly_ar) - 1):
            ax_, ay_ = poly_ar[k]
            bx_, by_ = poly_ar[k + 1]
            dx_, dy_ = bx_ - ax_, by_ - ay_
            l2 = dx_ * dx_ + dy_ * dy_
            t_ = 0.0 if l2 < 1e-9 else max(0.0, min(1.0, ((px - ax_) * dx_ + (py - ay_) * dy_) / l2))
            best_d2 = min(best_d2, (px - (ax_ + t_ * dx_)) ** 2 + (py - (ay_ + t_ * dy_)) ** 2)
        return math.sqrt(best_d2)

    def _safe_leg_s(apex_a: float, center_r: float, hb: float, s_max: float, sign_r: float, clip_a0: float, clip_a1: float, ring_ar: list[tuple[float, float]], inset_m: float) -> float:
        def _tips_ok(s_val: float) -> bool:
            for a_off, r_off in ((0.5 * hb, 0.5 * hb), (-0.5 * hb, -0.5 * hb)):
                ta = apex_a - s_val + a_off
                tr = center_r + sign_r * (s_val + r_off)
                if ta > clip_a1 - 0.5 or ta < clip_a0 + 0.5:
                    continue
                if not point_in_poly(ta, tr, ring_ar) or _poly_edge_dist_2d(ta, tr, ring_ar) < inset_m:
                    return False
            return True
        if _tips_ok(s_max):
            return s_max
        lo = max(0.5, (apex_a - clip_a1) + hb + 1.0) if apex_a > clip_a1 else 0.5
        if lo >= s_max or not _tips_ok(lo):
            lo = 0.5
        hi = s_max
        for _ in range(12):
            mid = 0.5 * (lo + hi)
            if _tips_ok(mid):
                lo = mid
            else:
                hi = mid
        return lo

    for grp_items in stopway_groups.values():
        group_max_a = max(it["max_a"] for it in grp_items)
        group_min_a = min(it["min_a"] for it in grp_items)
        group_total_len = group_max_a - group_min_a
        group_w = max(it["max_r"] - it["min_r"] for it in grp_items)
        # AC 150/5340-1M §2.10: 100 ft (30.48 m) when >= 250 ft (76.2 m); 50 ft (15.24 m) for shorter areas
        if group_total_len >= 76.2 and group_w >= 30.0:
            step_a = 30.48
        elif group_total_len >= 38.0:
            step_a = 15.24
        else:
            step_a = 10.0

        for it in grp_items:
            end_pt = it["end_pt"]
            fx, fy, rx, ry = it["fx"], it["fy"], it["rx"], it["ry"]
            ring_enu, ring_ar = it["ring_enu"], it["ring_ar"]
            min_a, max_a, min_r, max_r = it["min_a"], it["max_a"], it["min_r"], it["max_r"]
            pad_w = max_r - min_r
            center_r = 0.5 * (min_r + max_r)
            perp_w = max(0.91, min(2.65, pad_w * 0.040))
            hb = 0.5 * perp_w * math.sqrt(2.0)
            side_margin = min(0.95, max(0.45, pad_w * 0.015))
            arm_r = max(3.0, 0.5 * pad_w - side_margin)
            s_nom = max(1.0, arm_r - 0.5 * hb)

            def _emit_ar_poly(poly_ar: list[tuple[float, float]], rotate_to_apex: bool = False) -> None:
                if len(poly_ar) < 3 or abs(poly_area_2d(poly_ar)) < 1.5:
                    return
                if rotate_to_apex:
                    apex_idx = max(range(len(poly_ar)), key=lambda k: poly_ar[k][0])
                    poly_ar = poly_ar[apex_idx:] + poly_ar[:apex_idx]
                mc_a = sum(p[0] for p in poly_ar) / len(poly_ar)
                mc_r = sum(p[1] for p in poly_ar) / len(poly_ar)
                if not point_in_poly(mc_a, mc_r, ring_ar):
                    return
                ring_ll = [list(enu_to_ll(end_pt[0] + fx * pa + rx * pr, end_pt[1] + fy * pa + ry * pr, ref_lat, ref_lon)) for pa, pr in poly_ar]
                ring_ll.append(ring_ll[0])
                special_feats.append({
                    "geometry": {"type": "Polygon", "coordinates": [ring_ll]},
                    "properties": {"kind": "stopway_chevron", "icao": icao, "label": "", "cs_text": "", "chart_only": 0},
                })

            # AIM FIG 2-3-6: 3 ft (1.0 m) yellow demarcation bar at runway-most edge preceding displaced threshold
            clip_a0, clip_a1 = min_a, max_a
            if it["disp_m"] > 1.0 and abs(max_a - group_max_a) <= 2.5:
                bar_mid_a = max_a - 0.5
                rs_cross = []
                for k in range(len(ring_ar) - 1):
                    a1_, r1_ = ring_ar[k]
                    a2_, r2_ = ring_ar[k + 1]
                    if (a1_ <= bar_mid_a <= a2_) or (a2_ <= bar_mid_a <= a1_):
                        if abs(a2_ - a1_) > 1e-6:
                            rs_cross.append(r1_ + (bar_mid_a - a1_) / (a2_ - a1_) * (r2_ - r1_))
                br0 = (min(rs_cross) + 0.3) if len(rs_cross) >= 2 else (min_r + 0.3)
                br1 = (max(rs_cross) - 0.3) if len(rs_cross) >= 2 else (max_r - 0.3)
                if br1 - br0 >= 4.0:
                    _emit_ar_poly([(max_a - 1.0, br0), (max_a, br0), (max_a, br1), (max_a - 1.0, br1)])
                clip_a1 = max_a - 1.0

            apex_a = group_max_a + 0.5 * step_a
            c_idx = 0
            while apex_a >= clip_a0 + 6.0 and c_idx < 24:
                s_r = _safe_leg_s(apex_a, center_r, hb, s_nom, 1.0, clip_a0, clip_a1, ring_ar, min(0.65, side_margin * 0.8))
                s_l = _safe_leg_s(apex_a, center_r, hb, s_nom, -1.0, clip_a0, clip_a1, ring_ar, min(0.65, side_margin * 0.8))
                if apex_a + hb <= clip_a1 + 0.05 and apex_a - hb >= clip_a0 - 0.05 and s_r >= 2.0 and s_l >= 2.0:
                    raw_v = [
                        (apex_a + hb, center_r),
                        (apex_a - s_r + 0.5 * hb, center_r + s_r + 0.5 * hb),
                        (apex_a - s_r - 0.5 * hb, center_r + s_r - 0.5 * hb),
                        (apex_a - hb, center_r),
                        (apex_a - s_l - 0.5 * hb, center_r - s_l + 0.5 * hb),
                        (apex_a - s_l + 0.5 * hb, center_r - s_l - 0.5 * hb),
                    ]
                    clipped = clip_poly_rect_2d(raw_v, clip_a0, clip_a1, -1e9, 1e9)
                    _emit_ar_poly(clipped, rotate_to_apex=True)
                else:
                    if s_r >= 2.0:
                        quad_r = [
                            (apex_a + hb, center_r),
                            (apex_a - s_r + 0.5 * hb, center_r + s_r + 0.5 * hb),
                            (apex_a - s_r - 0.5 * hb, center_r + s_r - 0.5 * hb),
                            (apex_a - hb, center_r),
                        ]
                        _emit_ar_poly(clip_poly_rect_2d(quad_r, clip_a0, clip_a1, -1e9, 1e9))
                    if s_l >= 2.0:
                        quad_l = [
                            (apex_a + hb, center_r),
                            (apex_a - hb, center_r),
                            (apex_a - s_l - 0.5 * hb, center_r - s_l + 0.5 * hb),
                            (apex_a - s_l + 0.5 * hb, center_r - s_l - 0.5 * hb),
                        ]
                        _emit_ar_poly(clip_poly_rect_2d(quad_l, clip_a0, clip_a1, -1e9, 1e9))
                apex_a -= step_a
                c_idx += 1

    # Always collect Overture apron rings for progressive taxilane classification; extract gates early too
    for ov in ov_feats:
        if ov["class"] == "apron":
            g = ov["geometry"]
            polys = [g["coordinates"]] if g["type"] == "Polygon" else (g["coordinates"] if g["type"] == "MultiPolygon" else [])
            for poly in polys:
                if poly and poly[0] and len(poly[0]) >= 3:
                    pts_enu = [ll_to_enu(pt[1], pt[0], ref_lat, ref_lon) for pt in poly[0]]
                    ov_apron_polys_enu.append(pts_enu)

    ov_gates = []
    for ov in ov_feats:
        if ov["class"] == "airport_gate" and ov["geometry"]["type"] == "Point":
            glon, glat = ov["geometry"]["coordinates"]
            gx, gy = ll_to_enu(glat, glon, ref_lat, ref_lon)
            if math.hypot(gx, gy) <= 6500.0:
                ref = shorten_stand_label(str(ov["tags"].get("ref") or ""))
                ov_gates.append((ref, glat, glon, gx, gy))

    # Overture Apron, Filleted Taxiway & NASR Runway fallback ONLY when airport lacks FAA AM_Apron and AM_Taxiway
    max_rw_w = max((ax["w"] for ax in runway_axes_enu), default=22.0)
    fallback_twy_hw = 5.5 if max_rw_w < 25.0 else (7.5 if max_rw_w < 40.0 else 11.5)
    if not has_faa_apron and not has_faa_twy:
        for ax in runway_axes_enu:
            rect = oriented_rect_enu(
                0.5 * (ax["p1"][0] + ax["p2"][0]),
                0.5 * (ax["p1"][1] + ax["p2"][1]),
                ax["ux"], ax["uy"],
                ax["len"] * 0.5, ax["w"] * 0.5,
            )
            pavement_feats.append({
                "geometry": rect_to_geojson_poly(rect, ref_lat, ref_lon),
                "properties": {"kind": "runway_fallback", "icao": icao, "name": ax["name"], "surface": "1", "chart_only": 0},
            })
        for ov in ov_feats:
            if ov["class"] == "apron":
                g = ov["geometry"]
                polys = [g["coordinates"]] if g["type"] == "Polygon" else (g["coordinates"] if g["type"] == "MultiPolygon" else [])
                for poly in polys:
                    if poly and poly[0] and len(poly[0]) >= 3:
                        pts_enu = [ll_to_enu(pt[1], pt[0], ref_lat, ref_lon) for pt in poly[0]]
                        ip = poly_interior_point(pts_enu)
                        if ip is not None and not point_in_any_poly(ip[0], ip[1], runway_polys_enu):
                            pavement_feats.append({
                                "geometry": {"type": "Polygon", "coordinates": poly},
                                "properties": {"kind": "apron", "icao": icao, "name": "", "surface": "1", "chart_only": 0},
                            })
            elif ov["class"] == "taxiway":
                g = ov["geometry"]
                lines = [g["coordinates"]] if g["type"] == "LineString" else (g["coordinates"] if g["type"] == "MultiLineString" else [])
                for line in lines:
                    pts_raw = extend_taxiway_runway_stubs_enu([ll_to_enu(pt[1], pt[0], ref_lat, ref_lon) for pt in line], runway_axes_enu)
                    pts_enu = fillet_polyline_enu(pts_raw, radius_m=max(8.0, fallback_twy_hw * 1.4))
                    for i in range(len(pts_enu) - 1):
                        ax, ay = pts_enu[i]
                        bx, by = pts_enu[i + 1]
                        d = math.hypot(bx - ax, by - ay)
                        if d < 0.8:
                            continue
                        ux, uy = (bx - ax) / d, (by - ay) / d
                        rect = oriented_rect_enu(0.5 * (ax + bx), 0.5 * (ay + by), ux, uy, d * 0.5, fallback_twy_hw)
                        fallback_twy_polys_enu.append(rect)
                        pavement_feats.append({
                            "geometry": rect_to_geojson_poly(rect, ref_lat, ref_lon),
                            "properties": {"kind": "taxiway", "icao": icao, "name": "", "surface": "1", "chart_only": 0},
                        })
                    for vx, vy in pts_enu:
                        disc = circle_poly_enu(vx, vy, fallback_twy_hw, 12)
                        fallback_twy_polys_enu.append(disc)
                        pavement_feats.append({
                            "geometry": rect_to_geojson_poly(disc, ref_lat, ref_lon),
                            "properties": {"kind": "taxiway", "icao": icao, "name": "", "surface": "1", "chart_only": 0},
                        })

    # De-ice aprons from FAA AM_Apron
    for feat in faa_by_icao.get("AM_Apron", {}).get(icao, []):
        des = str((feat.get("properties") or {}).get("DESIGNATOR") or "").strip()
        if re.search(r"(DE-?IC|HOLDING PAD|BALL PARK)", des, re.I):
            special_feats.append({
                "geometry": feat["geometry"],
                "properties": {"kind": "deicing_pad", "icao": icao, "label": des.title(), "cs_text": "", "chart_only": 1},
            })

    # Structured Overrides (KEWR Ball Park bays, Secondary De-Icing Pad, Ramp Control Sectors)
    apt_ovr = overrides.get("airports", {}).get(icao, {})
    for pad in apt_ovr.get("deicing_pads", []):
        special_feats.append({
            "geometry": {"type": "Polygon", "coordinates": [pad["polygon"]]},
            "properties": {"kind": "deicing_pad", "icao": icao, "label": pad["name"], "cs_text": "", "chart_only": 1},
        })
        marking_lines.append({
            "geometry": {"type": "LineString", "coordinates": pad["polygon"]},
            "properties": {"kind": "deice_bay_line", "icao": icao, "freq": "", "on_runway": 0, "chart_only": 1},
        })
        for div in pad.get("dividers", []):
            marking_lines.append({
                "geometry": {"type": "LineString", "coordinates": div},
                "properties": {"kind": "deice_bay_line", "icao": icao, "freq": "", "on_runway": 0, "chart_only": 1},
            })
        for bay in pad.get("bays", []):
            label_feats.append({
                "geometry": {"type": "Point", "coordinates": [bay["lon"], bay["lat"]]},
                "properties": {"kind": "deice", "icao": icao, "name": bay["label"], "badge_id": "", "on_runway": 0, "chart_only": 1, "cs_text": ""},
            })
        label_feats.append({
            "geometry": {"type": "Point", "coordinates": [pad["label_lon"], pad["label_lat"]]},
            "properties": {"kind": "deice", "icao": icao, "name": pad.get("short_label", pad["name"]), "badge_id": "", "on_runway": 0, "chart_only": 1, "cs_text": ""},
        })

    for sec in apt_ovr.get("ramp_sectors", []):
        marking_lines.append({
            "geometry": {"type": "LineString", "coordinates": sec["boundary"]},
            "properties": {"kind": "ramp_sector_line", "icao": icao, "freq": sec["freq"], "on_runway": 0, "chart_only": 1},
        })
        for lbl in sec.get("labels", []):
            label_feats.append({
                "geometry": {"type": "Point", "coordinates": [lbl["lon"], lbl["lat"]]},
                "properties": {"kind": "ramp_freq", "icao": icao, "name": sec["freq"], "badge_id": f"ramp|{sec['freq']}", "on_runway": 0, "chart_only": 1, "cs_text": sec["name"]},
            })

    if not apt_ovr.get("ramp_sectors") and nasr_freqs.get(icao):
        apron_feats = faa_by_icao.get("AM_Apron", {}).get(icao, [])
        if apron_feats:
            g = apron_feats[0]["geometry"]
            ring = g["coordinates"][0] if g["type"] == "Polygon" else g["coordinates"][0][0]
            if ring:
                cx = sum(pt[0] for pt in ring) / len(ring)
                cy = sum(pt[1] for pt in ring) / len(ring)
                seen_f = []
                for f_item in nasr_freqs[icao]:
                    if f_item["freq"] not in seen_f and "RAMP" in f_item["use"]:
                        seen_f.append(f_item["freq"])
                for idx_f, freq_str in enumerate(seen_f[:2]):
                    label_feats.append({
                        "geometry": {"type": "Point", "coordinates": [cx + idx_f * 0.0008, cy]},
                        "properties": {"kind": "ramp_freq", "icao": icao, "name": freq_str, "badge_id": f"ramp|{freq_str}", "on_runway": 0, "chart_only": 1, "cs_text": "NASR Ramp Control"},
                    })

    # Hotspots & Special Movement (FAA)
    for feat in faa_by_icao.get("AM_Hotspot", {}).get(icao, []):
        p = feat.get("properties") or {}
        hid = str(p.get("HOT_ID") or "?").strip()
        cs_text = str(p.get("CS_TEXT") or "").strip()
        lbl = f"HS{hid}"
        special_feats.append({
            "geometry": feat["geometry"],
            "properties": {"kind": "hotspot", "icao": icao, "label": lbl, "cs_text": cs_text, "chart_only": 1},
        })
        g = feat["geometry"]
        ring = g["coordinates"][0] if g["type"] == "Polygon" else g["coordinates"][0][0]
        if ring:
            cx = sum(pt[0] for pt in ring) / len(ring)
            cy = sum(pt[1] for pt in ring) / len(ring)
            label_feats.append({
                "geometry": {"type": "Point", "coordinates": [cx, cy]},
                "properties": {"kind": "hotspot", "icao": icao, "name": lbl, "badge_id": f"hs|{hid}", "on_runway": 0, "chart_only": 1, "cs_text": cs_text},
            })

    for feat in faa_by_icao.get("AM_Special_Movement", {}).get(icao, []):
        p = feat.get("properties") or {}
        mt = str(p.get("MOVE_TYPE") or "")
        if mt in ("02", "04"):
            special_feats.append({
                "geometry": feat["geometry"],
                "properties": {"kind": "special_movement", "icao": icao, "label": "CLOSED" if mt == "04" else "RESTRICTED", "cs_text": str(p.get("CS_TEXT") or ""), "chart_only": 1},
            })

    # 3. Progressive 3-Tier Filleted Centerlines (Overture Maps) clipped strictly to Open FAA Pavement
    twy_polylines_enu: list[list[tuple[float, float]]] = []
    taxilane_segs_enu: list[tuple[tuple[float, float], tuple[float, float]]] = []
    twy_ref_lines: list[tuple[str, list[tuple[float, float]]]] = []
    open_pave_union = faa_twy_polys_enu + faa_apron_polys_enu + runway_polys_enu
    all_apron_polys_enu = faa_apron_polys_enu + ov_apron_polys_enu

    for ov in ov_feats:
        if ov["class"] not in ("taxiway", "taxilane"):
            continue
        g = ov["geometry"]
        lines = [g["coordinates"]] if g["type"] == "LineString" else (g["coordinates"] if g["type"] == "MultiLineString" else [])
        ref = str(ov["tags"].get("ref") or "").strip()
        for line in lines:
            if len(line) < 2:
                continue
            pts_raw = extend_taxiway_runway_stubs_enu([ll_to_enu(pt[1], pt[0], ref_lat, ref_lon) for pt in line], runway_axes_enu)
            # Filter out stray features outside airport area (>7 km from ref)
            if math.hypot(pts_raw[0][0], pts_raw[0][1]) > 7000.0 and math.hypot(pts_raw[-1][0], pts_raw[-1][1]) > 7000.0:
                continue
            fillet_r = 5.0 if ov["class"] == "taxilane" else (max(7.5, fallback_twy_hw * 1.35) if not has_faa_twy else 9.5)
            pts_enu = fillet_polyline_enu(pts_raw, radius_m=fillet_r)
            clipped_runs = clip_polyline_inside_polys(pts_enu, open_pave_union) if has_faa_twy else [pts_enu]
            for run_enu in clipped_runs:
                if len(run_enu) < 2:
                    continue
                mid = run_enu[len(run_enu) // 2]
                run_len_m = polyline_length_enu(run_enu)
                is_taxilane = ov["class"] == "taxilane"
                if not is_taxilane and all_apron_polys_enu:
                    if point_in_any_poly(mid[0], mid[1], all_apron_polys_enu) and not point_in_any_poly(mid[0], mid[1], faa_twy_polys_enu):
                        is_taxilane = True
                if not is_taxilane and not has_faa_twy and not ref and run_len_m < 85.0 and ov_gates:
                    if any(math.hypot(mid[0] - gx, mid[1] - gy) < 35.0 for _, _, _, gx, gy in ov_gates):
                        is_taxilane = True

                if is_taxilane:
                    kind = "apron_taxilane"
                elif ref or run_len_m >= 110.0 or (has_faa_twy and point_in_any_poly(mid[0], mid[1], faa_primary_twy_polys_enu) and run_len_m >= 45.0):
                    kind = "taxiway_centerline_primary"
                else:
                    kind = "taxiway_centerline_secondary"

                for draw_run in clip_runway_crossings_enu(run_enu, runway_axes_enu):
                    if len(draw_run) < 2 or polyline_length_enu(draw_run) < 1.5:
                        continue
                    run_ll = [list(enu_to_ll(p[0], p[1], ref_lat, ref_lon)) for p in draw_run]
                    marking_lines.append({
                        "geometry": {"type": "LineString", "coordinates": run_ll},
                        "properties": {"kind": kind, "icao": icao, "freq": ref if len(ref) <= 6 else "", "on_runway": 0, "chart_only": 0},
                    })
                if is_taxilane:
                    for i in range(len(run_enu) - 1):
                        taxilane_segs_enu.append((run_enu[i], run_enu[i + 1]))
                else:
                    twy_polylines_enu.append(run_enu)
                    if ref and len(ref) <= 6 and "_" not in ref:
                        twy_ref_lines.append((ref, run_enu))

    # Taxiway badges: STRICTLY authoritative FAA AM_Taxiway polygons when covered
    placed_twy_pts: list[tuple[str, float, float]] = []
    if has_faa_twy:
        candidates = []
        for feat in faa_by_icao.get("AM_Taxiway", {}).get(icao, []):
            des = str((feat.get("properties") or {}).get("DESIGNATOR") or "").strip()
            if not des or des == "UNK" or "_" in des or len(des) > 6:
                continue
            g = feat["geometry"]
            polys = [g["coordinates"]] if g["type"] == "Polygon" else g["coordinates"]
            for poly in polys:
                ring_enu = [ll_to_enu(pt[1], pt[0], ref_lat, ref_lon) for pt in poly[0]]
                holes_enu = [[ll_to_enu(pt[1], pt[0], ref_lat, ref_lon) for pt in h] for h in poly[1:]]
                area = abs(poly_area_2d(ring_enu))
                ip = poly_interior_point(ring_enu, holes_enu)
                if ip is not None and not point_in_any_poly(ip[0], ip[1], runway_polys_enu):
                    candidates.append((area, des, ip[0], ip[1]))
        candidates.sort(key=lambda item: -item[0])
        for _, des, mx, my in candidates:
            if any(nm == des and math.hypot(mx - px, my - py) < 75.0 for nm, px, py in placed_twy_pts):
                continue
            if any(math.hypot(mx - px, my - py) < 22.0 for _, px, py in placed_twy_pts):
                continue
            placed_twy_pts.append((des, mx, my))
            lon, lat = enu_to_ll(mx, my, ref_lat, ref_lon)
            label_feats.append({
                "geometry": {"type": "Point", "coordinates": [lon, lat]},
                "properties": {"kind": "taxiway", "icao": icao, "name": des, "badge_id": f"twy|{des}", "on_runway": 0, "chart_only": 1, "cs_text": ""},
            })
    else:
        # Fallback airports without FAA AM_Taxiway: clear runways for short stubs (e.g. KWRI K) and repeat long corridors (L, H)
        twy_by_des: dict[str, list[list[tuple[float, float]]]] = {}
        for des, pts in twy_ref_lines:
            twy_by_des.setdefault(des, []).append(pts)
        for des, poly_list in twy_by_des.items():
            poly_list.sort(key=lambda p: -polyline_length_enu(p))
            for pts in poly_list:
                t_len = polyline_length_enu(pts)
                if t_len < 320.0:
                    placed_one = False
                    for thresh_any in (24.0, 12.0):
                        for frac in (0.50, 0.28, 0.72, 0.16, 0.84, 0.08, 0.92):
                            cand = sample_polyline_at(pts, t_len * frac)
                            if point_in_any_poly(cand[0], cand[1], runway_polys_enu):
                                continue
                            if any(nm == des and math.hypot(cand[0] - px, cand[1] - py) < 85.0 for nm, px, py in placed_twy_pts):
                                continue
                            if any(math.hypot(cand[0] - px, cand[1] - py) < thresh_any for _, px, py in placed_twy_pts):
                                continue
                            placed_twy_pts.append((des, cand[0], cand[1]))
                            lon, lat = enu_to_ll(cand[0], cand[1], ref_lat, ref_lon)
                            label_feats.append({
                                "geometry": {"type": "Point", "coordinates": [lon, lat]},
                                "properties": {"kind": "taxiway", "icao": icao, "name": des, "badge_id": f"twy|{des}", "on_runway": 0, "chart_only": 1, "cs_text": ""},
                            })
                            placed_one = True
                            break
                        if placed_one:
                            break
                else:
                    s_cur = 150.0
                    added_for_line = 0
                    while s_cur <= t_len - 90.0:
                        cand = sample_polyline_at(pts, s_cur)
                        s_cur += 260.0
                        if point_in_any_poly(cand[0], cand[1], runway_polys_enu):
                            continue
                        if any(nm == des and math.hypot(cand[0] - px, cand[1] - py) < 180.0 for nm, px, py in placed_twy_pts):
                            continue
                        if any(math.hypot(cand[0] - px, cand[1] - py) < 28.0 for _, px, py in placed_twy_pts):
                            continue
                        placed_twy_pts.append((des, cand[0], cand[1]))
                        lon, lat = enu_to_ll(cand[0], cand[1], ref_lat, ref_lon)
                        label_feats.append({
                            "geometry": {"type": "Point", "coordinates": [lon, lat]},
                            "properties": {"kind": "taxiway", "icao": icao, "name": des, "badge_id": f"twy|{des}", "on_runway": 0, "chart_only": 1, "cs_text": ""},
                        })
                        added_for_line += 1
                    if added_for_line == 0:
                        for frac in (0.50, 0.25, 0.75):
                            cand = sample_polyline_at(pts, t_len * frac)
                            if not point_in_any_poly(cand[0], cand[1], runway_polys_enu) and not any(nm == des and math.hypot(cand[0] - px, cand[1] - py) < 85.0 for nm, px, py in placed_twy_pts):
                                placed_twy_pts.append((des, cand[0], cand[1]))
                                lon, lat = enu_to_ll(cand[0], cand[1], ref_lat, ref_lon)
                                label_feats.append({
                                    "geometry": {"type": "Point", "coordinates": [lon, lat]},
                                    "properties": {"kind": "taxiway", "icao": icao, "name": des, "badge_id": f"twy|{des}", "on_runway": 0, "chart_only": 1, "cs_text": ""},
                                })
                                break

    # 4. Pure FAA Geometric Pattern A Hold-Short Bars, Curved Enhanced Centerlines, & Flanking SPHPS
    def point_to_axis_dist(x: float, y: float, ax: dict) -> float:
        axdx = ax["p2"][0] - ax["p1"][0]
        axdy = ax["p2"][1] - ax["p1"][1]
        L2 = axdx * axdx + axdy * axdy
        if L2 < 1.0:
            return 1e9
        t = max(0.0, min(1.0, ((x - ax["p1"][0]) * axdx + (y - ax["p1"][1]) * axdy) / L2))
        return math.hypot(x - (ax["p1"][0] + axdx * t), y - (ax["p1"][1] + axdy * t))

    def min_dist_to_other_rwys(x: float, y: float, exclude_idx: int) -> float:
        best = 1e9
        for r_idx, ax in enumerate(runway_axes_enu):
            if r_idx == exclude_idx:
                continue
            d = point_to_axis_dist(x, y, ax) - ax["w"] * 0.5
            if d < best:
                best = d
        return best

    def probe_taxiway_bounds(bx: float, by: float, lx: float, ly: float) -> tuple[float, float]:
        pave_polys = faa_twy_polys_enu if has_faa_twy else fallback_twy_polys_enu
        fallback_half = 10.5 if has_faa_twy else max(4.5, fallback_twy_hw - 0.25)
        if not pave_polys:
            return fallback_half, fallback_half
        left_d, right_d = 0.0, 0.0
        for step_i in range(1, 49):
            dist = step_i * 0.5
            px, py = bx + lx * dist, by + ly * dist
            if point_in_any_poly(px, py, pave_polys) and not point_in_any_poly(px, py, runway_polys_enu):
                left_d = dist
            else:
                break
        for step_i in range(1, 49):
            dist = step_i * 0.5
            px, py = bx - lx * dist, by - ly * dist
            if point_in_any_poly(px, py, pave_polys) and not point_in_any_poly(px, py, runway_polys_enu):
                right_d = dist
            else:
                break
        left_out = max(3.5, min(22.0, left_d - 0.25)) if left_d >= 2.0 else fallback_half
        right_out = max(3.5, min(22.0, right_d - 0.25)) if right_d >= 2.0 else fallback_half
        return left_out, right_out

    def seg_to_seg_dist(a0: tuple[float, float], a1: tuple[float, float], b0: tuple[float, float], b1: tuple[float, float]) -> float:
        def pt_seg_d2(p: tuple[float, float], s0: tuple[float, float], s1: tuple[float, float]) -> float:
            dx_, dy_ = s1[0] - s0[0], s1[1] - s0[1]
            l2 = dx_ * dx_ + dy_ * dy_
            t_ = 0.0 if l2 < 1e-9 else max(0.0, min(1.0, ((p[0] - s0[0]) * dx_ + (p[1] - s0[1]) * dy_) / l2))
            return (p[0] - (s0[0] + t_ * dx_)) ** 2 + (p[1] - (s0[1] + t_ * dy_)) ** 2

        # Check proper segment intersection first
        def ccw(p1: tuple[float, float], p2: tuple[float, float], p3: tuple[float, float]) -> float:
            return (p2[0] - p1[0]) * (p3[1] - p1[1]) - (p2[1] - p1[1]) * (p3[0] - p1[0])

        d1, d2 = ccw(b0, b1, a0), ccw(b0, b1, a1)
        d3, d4 = ccw(a0, a1, b0), ccw(a0, a1, b1)
        if d1 * d2 <= 0.0 and d3 * d4 <= 0.0 and not (d1 == 0.0 and d2 == 0.0 and d3 == 0.0 and d4 == 0.0):
            return 0.0
        return math.sqrt(min(pt_seg_d2(a0, b0, b1), pt_seg_d2(a1, b0, b1), pt_seg_d2(b0, a0, a1), pt_seg_d2(b1, a0, a1)))

    placed_twy_holds: list[tuple[int, float, float, float, float, tuple[float, float], tuple[float, float]]] = []
    placed_rwy_holds: list[tuple[float, float]] = []
    placed_sphps: list[tuple[str, float, float]] = []

    enh_strokes: list[list[list[float]]] = []

    apt_elev_ft = float((nasr_meta.get(icao) or {}).get("elev_ft") or 0.0)
    elev_bonus_m = max(0.0, apt_elev_ft * 0.003048)
    apt_ils_list = nasr_ils.get(icao, [])

    densified_twys = [p for p in (densify_polyline_enu(raw, 4.0) for raw in twy_polylines_enu) if len(p) >= 2]
    twy_vert_bins: dict[tuple[int, int], list[tuple[int, int]]] = {}
    for pi, dpts in enumerate(densified_twys):
        for vi, (vx, vy) in enumerate(dpts):
            twy_vert_bins.setdefault((int(math.floor(vx / 5.0)), int(math.floor(vy / 5.0))), []).append((pi, vi))

    def nearby_twy_vertices(pi_cur: int, x: float, y: float, radius: float = 4.5) -> list[tuple[int, int]]:
        cx, cy = int(math.floor(x / 5.0)), int(math.floor(y / 5.0))
        out_v = []
        r2 = radius * radius
        for bx_c in range(cx - 1, cx + 2):
            for by_c in range(cy - 1, cy + 2):
                for pj, vj in twy_vert_bins.get((bx_c, by_c), ()):
                    if pj == pi_cur:
                        continue
                    qx, qy = densified_twys[pj][vj]
                    if (qx - x) ** 2 + (qy - y) ** 2 <= r2:
                        out_v.append((pj, vj))
        return out_v

    for r_idx, ax in enumerate(runway_axes_enu):
        rwy_w = ax["w"]
        has_cat23_ils = any(item["rwy_end"] in (ax["end1"], ax["end2"]) and "II" in item["cat"] for item in apt_ils_list)
        # FAA AC 150/5300-13B Table 3-8: ADG VI (>=58m wide or CAT II/III) 280 ft (85.34 m) + elevation adjustment
        base_setback = 85.34 if (rwy_w >= 58.0 or has_cat23_ils) else (76.20 if rwy_w >= 44.0 else (61.0 if rwy_w >= 29.0 else 38.1))
        setback_cl = max(rwy_w * 0.5 + 22.0, base_setback + elev_bonus_m)
        enter_thresh = rwy_w * 0.5 + 8.0
        rwy_lbl = normalize_rwy_label(ax["name"])
        all_dists = [[point_to_axis_dist(p[0], p[1], ax) for p in dpts] for dpts in densified_twys]

        # Seed BFS walk from every polyline corridor exit
        queue: list[tuple[int, int, int, float, list[tuple[float, float]], frozenset[int]]] = []
        spawned_forks: set[tuple[int, int]] = set()
        for pi, dpts in enumerate(densified_twys):
            dists = all_dists[pi]
            in_flags = [d <= enter_thresh for d in dists]
            if not any(in_flags):
                continue
            n = len(dpts)
            k = 0
            while k < n:
                if not in_flags[k]:
                    k += 1
                    continue
                end_k = k
                while end_k + 1 < n and in_flags[end_k + 1]:
                    end_k += 1
                for start_i, step_dir in ((k, -1), (end_k, +1)):
                    queue.append((pi, start_i, step_dir, setback_cl, [], frozenset({pi})))
                    spawned_forks.add((pi, step_dir))
                k = end_k + 1

        while queue:
            cur_pi, start_vi, step_dir, min_setback, prefix_trace, visited_polys = queue.pop(0)
            pts = densified_twys[cur_pi]
            dists = all_dists[cur_pi]
            n = len(pts)
            cur_i = start_vi
            walk_trace = list(prefix_trace)
            emitted_trunk = False
            while 0 <= cur_i + step_dir < n:
                nxt_i = cur_i + step_dir
                p0, p1 = pts[cur_i], pts[nxt_i]
                d0, d1 = dists[cur_i], dists[nxt_i]
                if not walk_trace or math.hypot(walk_trace[-1][0] - p0[0], walk_trace[-1][1] - p0[1]) > 0.5:
                    walk_trace.append(p0)

                # Check for diverging 1st-hop Y-fork branches near setback window [setback - 20m .. setback + 18m]
                if len(visited_polys) == 1 and rwy_w * 0.5 + 14.0 <= d0 <= setback_cl + 18.0:
                    tdx_m, tdy_m = p1[0] - p0[0], p1[1] - p0[1]
                    tL_m = max(1e-6, math.hypot(tdx_m, tdy_m))
                    umx, umy = tdx_m / tL_m, tdy_m / tL_m
                    for pj, vj in nearby_twy_vertices(cur_pi, p0[0], p0[1], 5.0):
                        if pj in visited_polys:
                            continue
                        b_pts = densified_twys[pj]
                        b_dists = all_dists[pj]
                        # Measure trunk chord ~32m ahead for filleted Y-forks that split gradually
                        t_look = min(n - 1, cur_i + 8) if step_dir > 0 else max(0, cur_i - 8)
                        tdx_c = pts[t_look][0] - p0[0]
                        tdy_c = pts[t_look][1] - p0[1]
                        tL_c = max(1e-6, math.hypot(tdx_c, tdy_c))
                        for b_dir in (-1, 1):
                            if (pj, b_dir) in spawned_forks:
                                continue
                            look_i = vj + b_dir * 9
                            if not (0 <= look_i < len(b_pts)):
                                look_i = (len(b_pts) - 1) if b_dir > 0 else 0
                            if look_i == vj:
                                continue
                            b_end_i = (len(b_pts) - 1) if b_dir > 0 else 0
                            if b_dists[look_i] <= d0 + 6.0 or b_dists[b_end_i] - d0 < 14.0:
                                continue
                            bdx, bdy = b_pts[look_i][0] - b_pts[vj][0], b_pts[look_i][1] - b_pts[vj][1]
                            bL = max(1e-6, math.hypot(bdx, bdy))
                            dot_chord = (bdx / bL) * (tdx_c / tL_c) + (bdy / bL) * (tdy_c / tL_c)
                            perp_out = abs((bdx / bL) * (-ax["uy"]) + (bdy / bL) * ax["ux"])
                            if dot_chord < 0.96 and perp_out >= 0.35:
                                spawned_forks.add((pj, b_dir))
                                queue.append((
                                    pj, vj, b_dir,
                                    max(setback_cl, d0 + 22.0),
                                    list(walk_trace),
                                    visited_polys | {pj},
                                ))

                if not emitted_trunk and d1 >= min_setback:
                    frac = 0.0 if abs(d1 - d0) < 1e-6 else max(0.0, min(1.0, (min_setback - d0) / (d1 - d0)))
                    bx = p0[0] + (p1[0] - p0[0]) * frac
                    by = p0[1] + (p1[1] - p0[1]) * frac
                    # Tangent pointing INTO runway is p0 -> p1 reversed (nxt -> cur)
                    tdx, tdy = p0[0] - p1[0], p0[1] - p1[1]
                    tL = math.hypot(tdx, tdy)
                    is_fork_branch = len(visited_polys) > 1
                    if tL >= 0.2:
                        tx, ty = tdx / tL, tdy / tL
                        lx, ly = -ty, tx
                        left_d, right_d = probe_taxiway_bounds(bx, by, lx, ly)
                        bar = [(bx - lx * right_d, by - ly * right_d), (bx + lx * left_d, by + ly * left_d)]
                        min_bar_sep = 16.0 if is_fork_branch else 10.0
                        overlaps_bar = any(
                            seg_to_seg_dist(bar[0], bar[1], hbar0, hbar1) < min_bar_sep
                            for _, _, _, _, _, hbar0, hbar1 in placed_twy_holds
                        )
                        hard_blocked = (
                            point_in_any_poly(bx, by, runway_polys_enu)
                            or min_dist_to_other_rwys(bx, by, r_idx) < 14.0
                            or (has_faa_twy and not point_in_any_poly(bx, by, faa_twy_polys_enu))
                            or any(
                                (math.hypot(bx - hx, by - hy) < 14.0)
                                or (ri == r_idx and math.hypot(bx - hx, by - hy) < 25.0 and abs(tx * htx + ty * hty) > 0.85)
                                for ri, hx, hy, htx, hty, _, _ in placed_twy_holds
                            )
                        )
                        if hard_blocked and not is_fork_branch:
                            emitted_trunk = True
                        elif not hard_blocked and overlaps_bar and is_fork_branch and d1 <= setback_cl + 65.0:
                            # Keep advancing along diverging Y-fork curve until bar clears trunk hold-short cleanly
                            pass
                        else:
                            emitted_trunk = True
                            if not hard_blocked and not overlaps_bar:
                                placed_twy_holds.append((r_idx, bx, by, tx, ty, bar[0], bar[1]))
                                emit_pattern_a_polyline(bar, (tx, ty), ref_lat, ref_lon, icao, rwy_lbl, 0, True, marking_lines, special_feats, svs_holds)
                                enh_trace = [(bx, by)] + extract_subpolyline(pts, nxt_i, step_dir, 45.7)
                                for side_m in (-0.45, 0.45):
                                    enh_strokes.extend(sample_dashed_lines_along(enh_trace, side_m, 2.74, 0.91, ref_lat, ref_lon))
                                emit_ground_sphps(
                                    bx, by, tx, ty, left_d, right_d, rwy_lbl,
                                    runway_polys_enu, placed_sphps, ref_lat, ref_lon, icao, special_feats,
                                )
                    else:
                        emitted_trunk = True
                    max_walk_d = setback_cl + (65.0 if is_fork_branch else 28.0)
                    if emitted_trunk and d0 > max_walk_d:
                        break
                elif emitted_trunk and d0 > setback_cl + (65.0 if len(visited_polys) > 1 else 28.0):
                    break
                cur_i = nxt_i

    # FAA Order 6750.16E & AIM FIG 2-3-16 ILS Critical Area Holding Position Markings ("Ladder")
    ils_rects_enu: list[tuple[dict, list[tuple[float, float]]]] = []
    for ils_item in apt_ils_list:
        re_id = ils_item["rwy_end"]
        matched_ax = None
        for ax in runway_axes_enu:
            if ax["end1"] == re_id:
                matched_ax = (ax["p1"], ax["ux"], ax["uy"], ax["len"])
                break
            if ax["end2"] == re_id:
                matched_ax = (ax["p2"], -ax["ux"], -ax["uy"], ax["len"])
                break
        if matched_ax is None:
            continue
        p_thr, ux_a, uy_a, rlen = matched_ax
        rx_a, ry_a = uy_a, -ux_a
        is_cat23 = "II" in ils_item["cat"]

        def _box_ar_poly(a0: float, a1: float, r0: float, r1: float) -> list[tuple[float, float]]:
            return [
                (p_thr[0] + ux_a * a0 + rx_a * r0, p_thr[1] + uy_a * a0 + ry_a * r0),
                (p_thr[0] + ux_a * a1 + rx_a * r0, p_thr[1] + uy_a * a1 + ry_a * r0),
                (p_thr[0] + ux_a * a1 + rx_a * r1, p_thr[1] + uy_a * a1 + ry_a * r1),
                (p_thr[0] + ux_a * a0 + rx_a * r1, p_thr[1] + uy_a * a0 + ry_a * r1),
            ]

        if ils_item["gs_lat"] is not None and ils_item["gs_lon"] is not None:
            gx, gy = ll_to_enu(ils_item["gs_lat"], ils_item["gs_lon"], ref_lat, ref_lon)
            a_gs = (gx - p_thr[0]) * ux_a + (gy - p_thr[1]) * uy_a
            r_gs = (gx - p_thr[0]) * rx_a + (gy - p_thr[1]) * ry_a
            if 10.0 <= abs(r_gs) <= 240.0 and -200.0 <= a_gs <= rlen + 200.0:
                gs_fwd = 396.0 if is_cat23 else 244.0
                side = 1.0 if r_gs >= 0.0 else -1.0
                r_out = side * (abs(r_gs) + 30.5)
                ils_rects_enu.append((ils_item, _box_ar_poly(a_gs - gs_fwd, a_gs + 30.5, min(0.0, r_out), max(0.0, r_out))))

        if ils_item["loc_lat"] is not None and ils_item["loc_lon"] is not None:
            lx_p, ly_p = ll_to_enu(ils_item["loc_lat"], ils_item["loc_lon"], ref_lat, ref_lon)
            a_loc = (lx_p - p_thr[0]) * ux_a + (ly_p - p_thr[1]) * uy_a
            loc_hw = 122.0 if is_cat23 else 61.0
            ils_rects_enu.append((ils_item, _box_ar_poly(a_loc - 610.0, a_loc + 15.0, -loc_hw, loc_hw)))

    placed_ils_holds: list[tuple[float, float]] = []
    for _, box_poly in ils_rects_enu:
        for dpts in densified_twys:
            in_flags = [point_in_poly(p[0], p[1], box_poly) for p in dpts]
            if not any(in_flags):
                continue
            for si in range(len(dpts) - 1):
                if in_flags[si] == in_flags[si + 1]:
                    continue
                p0, p1 = dpts[si], dpts[si + 1]
                # Cross boundary at segment midpoint (dpts is 4 m densified, refine to 0.5 m)
                lo_u, hi_u = 0.0, 1.0
                inside_at_0 = in_flags[si]
                for _ in range(5):
                    mid_u = 0.5 * (lo_u + hi_u)
                    mx = p0[0] + (p1[0] - p0[0]) * mid_u
                    my = p0[1] + (p1[1] - p0[1]) * mid_u
                    if point_in_poly(mx, my, box_poly) == inside_at_0:
                        lo_u = mid_u
                    else:
                        hi_u = mid_u
                u_c = 0.5 * (lo_u + hi_u)
                bx = p0[0] + (p1[0] - p0[0]) * u_c
                by = p0[1] + (p1[1] - p0[1]) * u_c
                tdx, tdy = p1[0] - p0[0], p1[1] - p0[1]
                tL = math.hypot(tdx, tdy)
                if tL < 0.2:
                    continue
                tx, ty = tdx / tL, tdy / tL
                if point_in_any_poly(bx, by, runway_polys_enu):
                    continue
                if min_dist_to_other_rwys(bx, by, -1) < 35.0:
                    continue
                if has_faa_twy and not point_in_any_poly(bx, by, faa_twy_polys_enu):
                    continue
                if any(math.hypot(bx - hx, by - hy) < 18.0 for _, hx, hy, _, _, _, _ in placed_twy_holds):
                    continue
                if any(math.hypot(bx - hx, by - hy) < 24.0 for hx, hy in placed_ils_holds):
                    continue
                placed_ils_holds.append((bx, by))
                lx, ly = -ty, tx
                left_d, right_d = probe_taxiway_bounds(bx, by, lx, ly)
                bar = [(bx - lx * right_d, by - ly * right_d), (bx + lx * left_d, by + ly * left_d)]
                emit_ils_ladder_marking(bar, ref_lat, ref_lon, icao, marking_lines, special_feats)

    if enh_strokes:
        marking_lines.append({
            "geometry": {"type": "MultiLineString", "coordinates": enh_strokes},
            "properties": {"kind": "enhanced_centerline", "icao": icao, "freq": "", "on_runway": 0, "chart_only": 0},
        })

    # Runway x Runway Geometric Hold-Shorts (Pattern A ONLY — zero SPHPS)
    for i in range(len(runway_axes_enu)):
        for j in range(i + 1, len(runway_axes_enu)):
            ra, rb = runway_axes_enu[i], runway_axes_enu[j]
            res = seg_intersect_params(ra["p1"], ra["p2"], rb["p1"], rb["p2"])
            if res is None:
                continue
            ta, tb = res
            if not (0.02 < ta < 0.98 and 0.02 < tb < 0.98):
                continue
            if abs(ra["ux"] * rb["uy"] - ra["uy"] * rb["ux"]) < 0.20:
                continue
            ix = ra["p1"][0] + (ra["p2"][0] - ra["p1"][0]) * ta
            iy = ra["p1"][1] + (ra["p2"][1] - ra["p1"][1]) * ta
            for held, crossed in ((ra, rb), (rb, ra)):
                setback = crossed["w"] * 0.5 + (76.2 if max(held["w"], crossed["w"]) >= 30.0 else 38.1)
                for sgn in (-1.0, 1.0):
                    proj_end = (
                        (held["p2"][0] - ix) * held["ux"] + (held["p2"][1] - iy) * held["uy"]
                        if sgn > 0
                        else -((held["p1"][0] - ix) * held["ux"] + (held["p1"][1] - iy) * held["uy"])
                    )
                    if proj_end < setback + 20.0:
                        continue
                    bx, by = ix + held["ux"] * sgn * setback, iy + held["uy"] * sgn * setback
                    ux, uy = -sgn * held["ux"], -sgn * held["uy"]
                    if any(math.hypot(bx - hx, by - hy) < 25.0 for hx, hy in placed_rwy_holds):
                        continue
                    placed_rwy_holds.append((bx, by))
                    lx, ly = -uy * held["w"] * 0.5, ux * held["w"] * 0.5
                    bar = [(bx - lx, by - ly), (bx + lx, by + ly)]
                    emit_pattern_a_polyline(bar, (ux, uy), ref_lat, ref_lon, icao, normalize_rwy_label(crossed["name"]), 1, False, marking_lines, special_feats, svs_holds)

    # 5. Stands / Parking Bays from Overture Maps `airport_gate` points (oriented by building / taxilane)
    for idx, (short, glat, glon, sx, sy) in enumerate(ov_gates):
        min_nbr = 999.0
        for jdx, (_, _, _, nx, ny) in enumerate(ov_gates):
            if idx != jdx:
                min_nbr = min(min_nbr, math.hypot(sx - nx, sy - ny))
        eff_w = min(33.0, max(12.0, min_nbr * 0.88))
        eff_l = min(34.0, max(14.0, eff_w * 1.1))

        # Orient tail toward nearest building or away from nearest taxilane
        ux, uy = 0.0, 1.0
        best_bd = 90.0
        for bx, by in faa_bldg_pts_enu:
            d = math.hypot(bx - sx, by - sy)
            if 1.0 < d < best_bd:
                best_bd = d
                ux, uy = (sx - bx) / d, (sy - by) / d
        else:
            if best_bd >= 90.0 and taxilane_segs_enu:
                best_td = 120.0
                for s0, s1 in taxilane_segs_enu:
                    mx, my = 0.5 * (s0[0] + s1[0]), 0.5 * (s0[1] + s1[1])
                    d = math.hypot(mx - sx, my - sy)
                    if 1.0 < d < best_td:
                        best_td = d
                        ux, uy = (mx - sx) / d, (my - sy) / d

        bay = oriented_rect_enu(sx, sy, ux, uy, eff_l * 0.5, eff_w * 0.5)
        stand_feats.append({
            "geometry": rect_to_geojson_poly(bay, ref_lat, ref_lon),
            "properties": {"icao": icao, "name": short, "icao_code": "C", "chart_only": 0},
        })
        if short:
            label_feats.append({
                "geometry": {"type": "Point", "coordinates": [glon, glat]},
                "properties": {"kind": "stand", "icao": icao, "name": short, "badge_id": f"stand|{short}", "on_runway": 0, "chart_only": 1, "cs_text": ""},
            })

    svs_entry = {"icao": icao, "stopways": svs_stopways, "hold_shorts": svs_holds} if (svs_stopways or svs_holds) else None
    return {
        "pavement": pavement_feats,
        "marking_lines": marking_lines,
        "special": special_feats,
        "stands": stand_feats,
        "labels": label_feats,
        "svs": svs_entry,
        "runway_polys_ll": [[list(enu_to_ll(x, y, ref_lat, ref_lon)) for x, y in r] for r in runway_polys_enu],
    }


def emit_taxiway_shoulders_and_edges(
    gpkg_path: Path,
    layer_docs: dict[str, list],
    runway_polys_by_icao: dict[str, list[list[tuple[float, float]]]],
) -> None:
    """Emit FAA AIM FIG 2-3-10 outer taxiway edge lines & perpendicular yellow shoulder stripes from dissolved SpatiaLite pavement."""
    conn = sqlite3.connect(str(gpkg_path))
    cols = [r[1] for r in conn.execute("PRAGMA table_info(pavement)").fetchall()]
    geom_col = "geom" if "geom" in cols else ("geometry" if "geometry" in cols else "GEOMETRY")
    rows = conn.execute(
        f"SELECT icao, kind, {geom_col} FROM pavement WHERE kind IN ('taxiway', 'apron', 'runway_fallback', 'stopway', 'emas', 'blastpad')"
    ).fetchall()
    conn.close()

    by_icao_twy: dict[str, list[list[list[tuple[float, float]]]]] = {}
    by_icao_excl: dict[str, list[list[tuple[float, float]]]] = {}
    for icao_c, kind, blob in rows:
        geom = decode_gpkg_geom(blob)
        if geom is None:
            continue
        polys = [geom["coordinates"]] if geom["type"] == "Polygon" else (geom["coordinates"] if geom["type"] == "MultiPolygon" else [])
        for poly in polys:
            if not poly or not poly[0] or len(poly[0]) < 4:
                continue
            if kind == "taxiway":
                by_icao_twy.setdefault(icao_c, []).append(poly)
            else:
                by_icao_excl.setdefault(icao_c, []).append(poly[0])

    def _bbox_of(ring: list[tuple[float, float]]) -> tuple[float, float, float, float]:
        xs = [p[0] for p in ring]
        ys = [p[1] for p in ring]
        return (min(xs), max(xs), min(ys), max(ys))

    def _in_poly_bbox(x: float, y: float, items: list[tuple[tuple[float, float, float, float], list[tuple[float, float]]]]) -> bool:
        for (x0, x1, y0, y1), ring in items:
            if x0 <= x <= x1 and y0 <= y <= y1 and point_in_poly(x, y, ring):
                return True
        return False

    def _near_excl(x: float, y: float, margin: float, excl_items: list[tuple[tuple[float, float, float, float], list[tuple[float, float]]]]) -> bool:
        m2 = margin * margin
        for (x0, x1, y0, y1), ring in excl_items:
            if x < x0 - margin or x > x1 + margin or y < y0 - margin or y > y1 + margin:
                continue
            if point_in_poly(x, y, ring):
                return True
            for k in range(len(ring) - 1):
                ax_, ay_ = ring[k]
                bx_, by_ = ring[k + 1]
                dx_, dy_ = bx_ - ax_, by_ - ay_
                l2 = dx_ * dx_ + dy_ * dy_
                t_ = 0.0 if l2 < 1e-9 else max(0.0, min(1.0, ((x - ax_) * dx_ + (y - ay_) * dy_) / l2))
                if (x - (ax_ + t_ * dx_)) ** 2 + (y - (ay_ + t_ * dy_)) ** 2 <= m2:
                    return True
        return False

    t_sh0 = time.monotonic()
    for idx_c, (icao_c, twy_polys_ll) in enumerate(by_icao_twy.items(), 1):
        if idx_c % 500 == 0:
            log(f"  shoulder progress: {idx_c}/{len(by_icao_twy)} ({time.monotonic() - t_sh0:.1f}s)")
        first_pt = twy_polys_ll[0][0][0]
        ref_lon, ref_lat = first_pt[0], first_pt[1]
        twy_ext_enu: list[tuple[tuple[float, float, float, float], list[tuple[float, float]]]] = []
        all_rings_enu: list[list[tuple[float, float]]] = []
        for poly in twy_polys_ll:
            ext_enu = [ll_to_enu(p[1], p[0], ref_lat, ref_lon) for p in poly[0]]
            twy_ext_enu.append((_bbox_of(ext_enu), ext_enu))
            all_rings_enu.append(ext_enu)
            for hole in poly[1:]:
                if len(hole) >= 4:
                    all_rings_enu.append([ll_to_enu(p[1], p[0], ref_lat, ref_lon) for p in hole])

        excl_items: list[tuple[tuple[float, float, float, float], list[tuple[float, float]]]] = []
        for r_ll in by_icao_excl.get(icao_c, []) + runway_polys_by_icao.get(icao_c, []):
            r_enu = [ll_to_enu(p[1], p[0], ref_lat, ref_lon) for p in r_ll]
            if len(r_enu) >= 3:
                excl_items.append((_bbox_of(r_enu), r_enu))

        for ring_enu in all_rings_enu:
            if len(ring_enu) < 4:
                continue
            pts = ring_enu[:-1]
            # Rotate ring to start on an excluded segment so closed rings don't split mid-curve
            rot = 0
            n_seg = len(pts)
            excl_flags = []
            for k in range(n_seg):
                pa, pb = pts[k], pts[(k + 1) % n_seg]
                mx, my = 0.5 * (pa[0] + pb[0]), 0.5 * (pa[1] + pb[1])
                excl_flags.append(_near_excl(mx, my, 3.5, excl_items))
            for k in range(n_seg):
                if excl_flags[k]:
                    rot = (k + 1) % n_seg
                    break
            pts_rot = pts[rot:] + pts[:rot]
            flags_rot = excl_flags[rot:] + excl_flags[:rot]

            runs: list[list[tuple[float, float]]] = []
            cur_run: list[tuple[float, float]] = []
            for k in range(n_seg):
                if not flags_rot[k]:
                    pa, pb = pts_rot[k], pts_rot[(k + 1) % n_seg]
                    if not cur_run:
                        cur_run = [pa, pb]
                    else:
                        cur_run.append(pb)
                elif cur_run:
                    runs.append(cur_run)
                    cur_run = []
            if cur_run:
                runs.append(cur_run)

            for run in runs:
                rlen = polyline_length_enu(run)
                if rlen < 12.0:
                    continue
                layer_docs["markings_line"].append({
                    "geometry": {"type": "LineString", "coordinates": [list(enu_to_ll(q[0], q[1], ref_lat, ref_lon)) for q in run]},
                    "properties": {"kind": "taxiway_edge", "icao": icao_c, "freq": "", "on_runway": 0, "chart_only": 0},
                })
                # Walk arc-length along outer edge and place AIM FIG 2-3-10 perpendicular yellow stripes
                seg_meta = []
                acc = 0.0
                for si in range(len(run) - 1):
                    pa, pb = run[si], run[si + 1]
                    sl = math.hypot(pb[0] - pa[0], pb[1] - pa[1])
                    if sl < 0.2:
                        continue
                    tx, ty = (pb[0] - pa[0]) / sl, (pb[1] - pa[1]) / sl
                    nlx, nly = -ty, tx
                    mx, my = 0.5 * (pa[0] + pb[0]), 0.5 * (pa[1] + pb[1])
                    nx_out, ny_out = (-nlx, -nly) if _in_poly_bbox(mx + nlx * 1.1, my + nly * 1.1, twy_ext_enu) else (nlx, nly)
                    seg_meta.append((acc, acc + sl, pa, tx, ty, nx_out, ny_out))
                    acc += sl
                if not seg_meta:
                    continue
                s_cur = 7.0
                while s_cur <= acc - 5.0:
                    chosen = None
                    for idx_s, (a0, a1, pa, tx, ty, nx, ny) in enumerate(seg_meta):
                        if a0 <= s_cur <= a1:
                            chosen = (idx_s, a0, pa, tx, ty, nx, ny)
                            break
                    if chosen is None:
                        break
                    idx_s, a0, pa, tx, ty, nx, ny = chosen
                    # Check curvature over neighboring segment to step 50 ft (15.2 m) on curves vs 100 ft (30.5 m) on tangents
                    curved = False
                    if idx_s + 1 < len(seg_meta):
                        dot_n = max(-1.0, min(1.0, tx * seg_meta[idx_s + 1][3] + ty * seg_meta[idx_s + 1][4]))
                        if dot_n < 0.978:
                            curved = True
                    ds = s_cur - a0
                    px, py = pa[0] + tx * ds, pa[1] + ty * ds
                    if not _near_excl(px + nx * 1.6, py + ny * 1.6, 1.5, excl_items) and not _in_poly_bbox(px + nx * 2.8, py + ny * 2.8, twy_ext_enu):
                        hw = 0.455
                        d_in, d_out = 0.25, 2.35
                        qpts = [
                            enu_to_ll(px - tx * hw + nx * d_in, py - ty * hw + ny * d_in, ref_lat, ref_lon),
                            enu_to_ll(px + tx * hw + nx * d_in, py + ty * hw + ny * d_in, ref_lat, ref_lon),
                            enu_to_ll(px + tx * hw + nx * d_out, py + ty * hw + ny * d_out, ref_lat, ref_lon),
                            enu_to_ll(px - tx * hw + nx * d_out, py - ty * hw + ny * d_out, ref_lat, ref_lon),
                        ]
                        ring_ll = [[q[0], q[1]] for q in qpts]
                        ring_ll.append(ring_ll[0])
                        layer_docs["special"].append({
                            "geometry": {"type": "Polygon", "coordinates": [ring_ll]},
                            "properties": {"kind": "taxiway_shoulder_stripe", "icao": icao_c, "label": "", "cs_text": "", "chart_only": 0},
                        })
                    s_cur += 15.2 if curved else 30.5


def build_pmtiles(
    layer_docs: dict[str, list],
    work_dir: Path,
    out_pmtiles: Path,
    runway_polys_by_icao: dict[str, list[list[tuple[float, float]]]],
) -> None:
    if not shutil.which(OGR2OGR_BIN) and not Path(OGR2OGR_BIN).is_file():
        raise RuntimeError(f"ogr2ogr not found at {OGR2OGR_BIN}")
    gpkg_path = work_dir / "airport_surface.gpkg"
    if gpkg_path.exists():
        gpkg_path.unlink()

    layer_order = [
        ("pavement", "POLYGON"),
        ("markings_line", "LINESTRING"),
        ("special", "POLYGON"),
        ("stands", "POLYGON"),
        ("labels", "POINT"),
    ]
    conf = {}
    layer_z = {
        "pavement": (11, 15),
        "markings_line": (12, 15),
        "special": (12, 15),
        "stands": (13, 15),
        "labels": (12, 15),
    }
    for lname, geom_t in layer_order:
        feats = layer_docs[lname]
        if not feats:
            continue
        conf[lname] = {"minzoom": layer_z[lname][0], "maxzoom": layer_z[lname][1]}
        gj_path = work_dir / f"{lname}.geojson"
        rfc_feats = [
            {"type": "Feature", "geometry": feat["geometry"], "properties": feat["properties"]}
            for feat in feats
        ]
        with gj_path.open("w", encoding="utf-8") as f:
            json.dump({"type": "FeatureCollection", "features": rfc_feats}, f)
        if lname == "pavement":
            raw_gpkg = work_dir / "raw_pavement.gpkg"
            if raw_gpkg.exists():
                raw_gpkg.unlink()
            subprocess.run(
                [OGR2OGR_BIN, "-f", "GPKG", "-nln", "raw_pave", "-nlt", "PROMOTE_TO_MULTI", str(raw_gpkg), str(gj_path)],
                check=True,
            )
            log("Dissolving pavement seams & generating outer taxiway shoulders via SpatiaLite...")
            dissolved_sql = (
                "SELECT icao, kind, ST_Union(ST_Buffer(geom, 0)) AS geom FROM raw_pave GROUP BY icao, kind "
                "UNION ALL "
                "SELECT icao, 'shoulder' AS kind, ST_Buffer(ST_Union(ST_Buffer(geom, 0)), 0.000042) AS geom "
                "FROM raw_pave WHERE kind='taxiway' GROUP BY icao"
            )
            cmd = [OGR2OGR_BIN, "-f", "GPKG"]
            if gpkg_path.exists():
                cmd.extend(["-update", "-append"])
            cmd.extend(["-dialect", "sqlite", "-sql", dissolved_sql, "-nln", "pavement", "-nlt", "PROMOTE_TO_MULTI", str(gpkg_path), str(raw_gpkg)])
            subprocess.run(cmd, check=True)
            log("Generating FAA AIM FIG 2-3-10 outer taxiway edge & shoulder stripe markings...")
            emit_taxiway_shoulders_and_edges(gpkg_path, layer_docs, runway_polys_by_icao)
            continue

        cmd = [OGR2OGR_BIN, "-f", "GPKG"]
        if gpkg_path.exists():
            cmd.extend(["-update", "-append"])
        cmd.extend(["-nln", lname, "-nlt", "PROMOTE_TO_MULTI" if geom_t != "POINT" else "POINT", str(gpkg_path), str(gj_path)])
        subprocess.run(cmd, check=True)

    conf_path = work_dir / "pmtiles_conf.json"
    conf_path.write_text(json.dumps(conf), encoding="utf-8")
    tmp_pm = out_pmtiles.with_suffix(".pmtiles.tmp")
    if tmp_pm.exists():
        tmp_pm.unlink()
    cmd = [
        OGR2OGR_BIN, "-f", "PMTiles",
        "-dsco", "NAME=Flightbag Airport Surface",
        "-dsco", "TYPE=overlay",
        "-dsco", "MINZOOM=11",
        "-dsco", "MAXZOOM=15",
        "-dsco", "EXTENT=8192",
        "-dsco", "BUFFER=160",
        "-dsco", "MAX_SIZE=1500000",
        "-dsco", "SIMPLIFICATION=0.25",
        "-dsco", "SIMPLIFICATION_MAX_ZOOM=0",
        "-dsco", f"CONF={conf_path}",
        str(tmp_pm),
        str(gpkg_path),
    ]
    log(f"Compiling {out_pmtiles.name} via ogr2ogr...")
    subprocess.run(cmd, check=True)
    tmp_pm.replace(out_pmtiles)


def parse_args() -> argparse.Namespace:
    repo_root = Path(__file__).resolve().parent.parent
    p = argparse.ArgumentParser(description="Build Flightbag airport surface PMTiles & SVS pack (FAA + Overture).")
    p.add_argument("--cycle", default="2026-10-29", help="AIRAC cycle effective date YYYY-MM-DD")
    p.add_argument("--cache-dir", default=str(repo_root / "data" / "cache"), help="Cache root directory")
    p.add_argument("--out-dir", default="", help="Output directory (defaults to dist/cycles/<cycle>)")
    p.add_argument("--airports", default="", help="Optional comma-separated ICAO subset for dev builds")
    p.add_argument("--overture-release", default=DEFAULT_OVERTURE_RELEASE, help="Overture Maps release tag")
    p.add_argument("--refresh-faa", action="store_true", help="Force re-fetch FAA AIS FeatureServers")
    p.add_argument("--refresh-overture", action="store_true", help="Force re-extract Overture Maps US airport GPKG")
    return p.parse_args()


def main() -> int:
    args = parse_args()
    repo_root = Path(__file__).resolve().parent.parent
    cache_root = Path(args.cache_dir)
    out_dir = Path(args.out_dir) if args.out_dir else (repo_root / "dist" / "cycles" / args.cycle)
    out_dir.mkdir(parents=True, exist_ok=True)

    faa_cache = cache_root / "faa_ais" / args.cycle
    ov_cache = cache_root / "overture"
    faa_cache.mkdir(parents=True, exist_ok=True)
    ov_cache.mkdir(parents=True, exist_ok=True)

    overrides_path = repo_root / "styles" / "airport_surface_overrides.json"
    if not overrides_path.is_file():
        overrides_path = repo_root / "data" / "airport_surface_overrides.json"
    overrides = json.loads(overrides_path.read_text(encoding="utf-8")) if overrides_path.is_file() else {"airports": {}}

    faa_by_icao: dict[str, dict[str, list]] = {}
    all_icaos: set[str] = set(PRIORITY_AIRPORTS)
    for lyr in FAA_LAYERS:
        doc = fetch_faa_layer(lyr, faa_cache, args.refresh_faa)
        bucket: dict[str, list] = {}
        for feat in doc.get("features") or []:
            p = feat.get("properties") or {}
            # Operational integrity: skip CLOSED FAA taxiways (TWY_OPER='7') and CLOSED runways (RWY_OPER='7')
            if lyr == "AM_Taxiway" and str(p.get("TWY_OPER") or "2") != "2":
                continue
            if lyr == "AM_Runway" and str(p.get("RWY_OPER") or "2") != "2":
                continue
            icao = str(p.get("ICAO_ID") or "").strip().upper()
            faa_id = str(p.get("FAA_ID") or "").strip().upper()
            code = icao or (f"K{faa_id}" if len(faa_id) == 3 and faa_id.isalpha() else faa_id)
            if code and feat.get("geometry"):
                bucket.setdefault(code, []).append(feat)
                all_icaos.add(code)
        faa_by_icao[lyr] = bucket

    ov_gpkg = sync_overture_airport_infra(ov_cache, args.overture_release, args.refresh_overture)
    ov_conn = sqlite3.connect(str(ov_gpkg))
    nasr_rwys, nasr_freqs, nasr_coords, nasr_meta, nasr_ils = load_nasr_data(cache_root, args.cycle)
    for code, meta in nasr_meta.items():
        if meta["ownership"] in MILITARY_OWNERSHIP or meta["towered"] or (meta["has_hard"] and meta["longest_ft"] >= 3500.0):
            all_icaos.add(code)

    target_icaos = sorted({a.strip().upper() for a in args.airports.split(",") if a.strip()}) if args.airports.strip() else sorted(all_icaos)
    log(f"Synthesizing {len(target_icaos)} target airports...")
    t_syn0 = time.monotonic()

    layers = {k: [] for k in ("pavement", "markings_line", "special", "stands", "labels")}
    svs_airports: dict[str, dict] = {}
    runway_polys_by_icao: dict[str, list] = {}
    for idx_a, icao in enumerate(target_icaos, 1):
        if idx_a % 250 == 0:
            log(f"  synth progress: {idx_a}/{len(target_icaos)} ({time.monotonic() - t_syn0:.1f}s)")
        res = process_airport(icao, faa_by_icao, ov_conn, nasr_rwys, nasr_freqs, nasr_coords, nasr_meta, nasr_ils, overrides)
        layers["pavement"].extend(res["pavement"])
        layers["markings_line"].extend(res["marking_lines"])
        layers["special"].extend(res["special"])
        layers["stands"].extend(res["stands"])
        layers["labels"].extend(res["labels"])
        if res["runway_polys_ll"]:
            runway_polys_by_icao[icao] = res["runway_polys_ll"]
        if res["svs"] is not None:
            svs_airports[icao] = res["svs"]
    ov_conn.close()

    log(
        f"Synthesized {len(target_icaos)} airports (FAA + Overture {args.overture_release}, zero Gateway): "
        f"pavement={len(layers['pavement'])}, markings_line={len(layers['markings_line'])}, "
        f"stands={len(layers['stands'])}, special={len(layers['special'])}, labels={len(layers['labels'])}"
    )

    work_dir = cache_root / "_surface_build_tmp"
    if work_dir.exists():
        shutil.rmtree(work_dir)
    work_dir.mkdir(parents=True, exist_ok=True)
    pmtiles_path = out_dir / "airport_surface.pmtiles"
    build_pmtiles(layers, work_dir, pmtiles_path, runway_polys_by_icao)
    shutil.rmtree(work_dir, ignore_errors=True)

    sha = hashlib.sha256(pmtiles_path.read_bytes()).hexdigest()
    size_bytes = pmtiles_path.stat().st_size
    (out_dir / "airport_surface.pmtiles.sha256").write_text(f"{sha}  airport_surface.pmtiles\n", encoding="utf-8")

    svs_path = out_dir / "airport_surface_svs.json"
    svs_path.write_text(json.dumps({"schema_version": 1, "cycle": args.cycle, "airports": svs_airports}), encoding="utf-8")

    eff_date = dt.date.fromisoformat(args.cycle)
    exp_date = eff_date + dt.timedelta(days=28)
    manifest = {
        "schema_version": 1,
        "airac_code": f"{eff_date.strftime('%y')}{((eff_date - dt.date(eff_date.year, 1, 1)).days // 28) + 1:02d}",
        "effective_date": eff_date.isoformat(),
        "expires_date": exp_date.isoformat(),
        "effective_from_utc": f"{eff_date.isoformat()}T09:01:00Z",
        "effective_until_utc": f"{exp_date.isoformat()}T09:01:00Z",
        "airport_count": len(target_icaos),
        "sources": {
            "faa_ais_layers": FAA_LAYERS,
            "faa_nasr_cycle": args.cycle,
            "overture_maps_release": args.overture_release,
        },
        "airport_surface_pmtiles": {
            "file": "airport_surface.pmtiles",
            "size_bytes": size_bytes,
            "sha256_hex": sha,
            "min_zoom": 11,
            "max_zoom": 15,
            "bounds": list(US_BBOX),
        },
    }
    (out_dir / "airport_surface_manifest.json").write_text(json.dumps(manifest, indent=2), encoding="utf-8")
    log(f"Wrote {pmtiles_path} ({size_bytes / 1048576:.2f} MiB, sha256={sha[:12]}...)")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
