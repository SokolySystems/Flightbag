#!/usr/bin/env python3
"""
Verify generated `airport_surface.pmtiles` and `airport_surface_svs.json`
against spatial, FAA marking, and content invariants for KEWR, KJFK, 47N, KDOV.
"""

from __future__ import annotations

import argparse
import json
import math
import os
from pathlib import Path
import subprocess

OGRINFO_BIN = os.environ.get("OGRINFO_BIN", "/opt/homebrew/bin/ogrinfo")


def query_pmtiles_features(pmtiles: Path, layer: str, where: str) -> list[dict]:
    cmd = [
        OGRINFO_BIN, "-q", "-json", "-features", "-ro",
        "-where", where,
        str(pmtiles),
        layer,
    ]
    res = subprocess.run(cmd, check=True, capture_output=True, text=True)
    doc = json.loads(res.stdout)
    out = []
    for lyr in doc.get("layers", []):
        out.extend(lyr.get("features", []))
    return out


def point_coords(geom: dict) -> tuple[float, float]:
    if geom["type"] == "MultiPoint":
        return geom["coordinates"][0][0], geom["coordinates"][0][1]
    return geom["coordinates"][0], geom["coordinates"][1]


def main() -> int:
    repo_root = Path(__file__).resolve().parent.parent
    p = argparse.ArgumentParser()
    p.add_argument("--dist-dir", default=str(repo_root / "dist" / "cycles" / "2026-10-29"))
    args = p.parse_args()

    dist_dir = Path(args.dist_dir)
    pmtiles = dist_dir / "airport_surface.pmtiles"
    svs_json = dist_dir / "airport_surface_svs.json"
    manifest_json = dist_dir / "airport_surface_manifest.json"
    for req in (pmtiles, svs_json, manifest_json):
        assert req.is_file(), f"missing artifact: {req}"

    manifest = json.loads(manifest_json.read_text(encoding="utf-8"))
    sources = manifest.get("sources") or {}
    assert not any("gateway" in k.lower() for k in sources), f"Forbidden Gateway source in manifest: {sources}"
    assert sources.get("overture_maps_release"), f"Missing overture_maps_release in manifest: {sources}"

    svs = json.loads(svs_json.read_text(encoding="utf-8"))
    for code in ("KEWR", "KIAD", "KADW", "KWAL", "47N", "KDOV"):
        assert code in svs["airports"], f"{code} missing from airport_surface_svs.json"

    kewr_svs = svs["airports"]["KEWR"]
    assert len(kewr_svs["stopways"]) >= 4, f"KEWR stopways unexpected: {len(kewr_svs['stopways'])}"
    kewr_rwy_rwy = [h for h in kewr_svs["hold_shorts"] if h["on_runway"]]
    kewr_twy_rwy = [h for h in kewr_svs["hold_shorts"] if not h["on_runway"]]
    assert len(kewr_twy_rwy) >= 12, f"KEWR twy-rwy holds too few: {len(kewr_twy_rwy)}"
    assert len(kewr_rwy_rwy) >= 2, f"KEWR rwy-rwy holds too few: {len(kewr_rwy_rwy)}"
    assert all((not h["sphps"]) and (not h["enhanced"]) for h in kewr_rwy_rwy), (
        "Runway-runway hold-short must have NO SPHPS and NO enhanced centerline"
    )
    assert all(h["sphps"] for h in kewr_twy_rwy), "Taxiway-runway hold-short must include SPHPS"

    # KEWR HS1 ROI hold-short count sanity (no duplicate stack on Z7)
    hs1_holds = [
        h for h in kewr_svs["hold_shorts"]
        if 40.7010 <= h["lat0"] <= 40.7042 and -74.1665 <= h["lon0"] <= -74.1605
    ]
    assert 2 <= len(hs1_holds) <= 14, f"KEWR HS1 hold-short count abnormal: {len(hs1_holds)}"

    # Check PMTiles layers
    kewr_labels = query_pmtiles_features(pmtiles, "labels", "icao='KEWR'")
    kewr_kinds = {f["properties"]["kind"] for f in kewr_labels}
    assert "sphps" not in kewr_kinds, "Billboard point sphps must be retired in favor of ground-painted polygons"
    for req_k in ("taxiway", "hotspot", "ramp_freq", "deice", "stand"):
        assert req_k in kewr_kinds, f"KEWR labels missing kind={req_k}"

    # Verify FAA AM_Taxiway naming: KEWR must have Z7 and ZERO ZA!
    kewr_twy_names = [f["properties"]["name"] for f in kewr_labels if f["properties"]["kind"] == "taxiway"]
    assert "Z7" in kewr_twy_names, f"KEWR missing FAA Z7 label: {sorted(set(kewr_twy_names))}"
    assert "ZA" not in kewr_twy_names, "KEWR must NOT contain stale X-Plane ZA label!"

    freqs = {f["properties"]["name"] for f in kewr_labels if f["properties"]["kind"] == "ramp_freq"}
    for expected in ("123.85", "130.375", "132.45"):
        assert expected in freqs, f"KEWR missing ramp frequency {expected}, got {freqs}"

    hs = [f["properties"] for f in kewr_labels if f["properties"]["kind"] == "hotspot"]
    assert any(h["name"] == "HS1" and "Zulu" in h.get("cs_text", "") for h in hs), f"KEWR HS1 missing/incomplete: {hs}"

    kewr_stands = query_pmtiles_features(pmtiles, "stands", "icao='KEWR'")
    assert len(kewr_stands) >= 80, f"KEWR stands count too low: {len(kewr_stands)}"

    kewr_pave = query_pmtiles_features(pmtiles, "pavement", "icao='KEWR'")
    pave_kinds = {f["properties"]["kind"] for f in kewr_pave}
    assert "shoulder" in pave_kinds and "taxiway" in pave_kinds, f"KEWR pavement missing shoulder/taxiway: {pave_kinds}"

    kewr_ml = query_pmtiles_features(pmtiles, "markings_line", "icao='KEWR'")
    ml_kinds = {f["properties"]["kind"] for f in kewr_ml}
    for req_ml in ("taxiway_centerline_primary", "taxiway_centerline_secondary", "apron_taxilane", "hold_short_solid", "hold_short_dash", "enhanced_centerline"):
        assert req_ml in ml_kinds, f"KEWR markings_line missing {req_ml}: {ml_kinds}"

    kewr_sp = query_pmtiles_features(pmtiles, "special", "icao='KEWR'")
    sp_kinds = {f["properties"]["kind"] for f in kewr_sp}
    for req_sp in (
        "stopway_chevron",
        "sphps_border", "sphps_bg", "sphps_glyph",
        "hold_short_backing_poly", "hold_short_solid_poly", "hold_short_dash_poly",
    ):
        assert req_sp in sp_kinds, f"KEWR special missing {req_sp}: {sp_kinds}"
    # Verify bilateral SPHPS pairs on the same hold-short have matching heights
    sphps_boxes = []
    for f in kewr_sp:
        if f["properties"]["kind"] != "sphps_bg":
            continue
        g = f["geometry"]
        ring = g["coordinates"][0][0] if g["type"] == "MultiPolygon" else g["coordinates"][0]
        if len(ring) < 4:
            continue
        edges = [
            math.hypot(ring[(k + 1) % 4][0] - ring[k][0], ring[(k + 1) % 4][1] - ring[k][1])
            for k in range(4)
        ]
        # Ignore thin tile-boundary sliver clips; check box height (= shorter side = char_h * 1.38)
        cx = sum(p[0] for p in ring[:-1]) / len(ring[:-1])
        cy = sum(p[1] for p in ring[:-1]) / len(ring[:-1])
        dx, dy = ring[1][0] - ring[0][0], ring[1][1] - ring[0][1]
        el = math.hypot(dx, dy)
        ux, uy = (dx / el, dy / el) if el > 1e-6 else (1.0, 0.0)
        sphps_boxes.append((f["properties"]["label"], cx, cy, min(edges), max(edges), ux, uy))
    for i in range(len(sphps_boxes)):
        for j in range(i + 1, len(sphps_boxes)):
            lbl_i, xi, yi, hi, wi, uxi, uyi = sphps_boxes[i]
            lbl_j, xj, yj, hj, wj, uxj, uyj = sphps_boxes[j]
            if lbl_i == lbl_j and wi >= 7.0 and wj >= 7.0 and math.hypot(xi - xj, yi - yj) <= 22.0:
                if abs(uxi * uxj + uyi * uyj) > 0.96 or abs(uxi * uyj - uyi * uxj) > 0.96:
                    ratio = max(hi, hj) / max(1e-6, min(hi, hj))
                    assert ratio <= 1.08, f"KEWR bilateral SPHPS '{lbl_i}' mismatched heights: {hi:.2f} vs {hj:.2f} (ratio={ratio:.2f})"
    chevs = [f for f in kewr_sp if f["properties"]["kind"] == "stopway_chevron"]
    assert len(chevs) >= 8, f"KEWR filled stopway_chevron count too low: {len(chevs)}"
    # Verify RWY 22R northern blastpad chevron apex points SOUTH-WEST (into runway, lower lat than trailing arms)
    # and wings span >= 75% of blastpad width
    def merc_to_ll(pt):
        lon = math.degrees(pt[0] / 6378137.0)
        lat = math.degrees(2.0 * math.atan(math.exp(pt[1] / 6378137.0)) - math.pi / 2.0)
        return lon, lat
    north_chevs = []
    north_partial = 0
    north_spans = []
    for f in chevs:
        g = f["geometry"]
        ring = g["coordinates"][0][0] if g["type"] == "MultiPolygon" else g["coordinates"][0]
        lats = [merc_to_ll(p)[1] for p in ring]
        lons = [merc_to_ll(p)[0] for p in ring]
        alon, alat = merc_to_ll(ring[0])
        if alat > 40.7025 and -74.164 < alon < -74.160:
            if len(ring) in (4, 5):
                north_partial += 1
                continue
            if len(ring) < 6:
                continue
            # Verify apex sits closer to runway (south/lower lat) than trailing wing tips
            assert min(lats) < max(lats) - 0.0001 and alat < sum(lats) / len(lats), (
                f"KEWR 22R chevron apex {alat} must point INTO runway (centroid lat {sum(lats)/len(lats)})!"
            )
            span_m = math.hypot((max(lons) - min(lons)) * 111320.0 * math.cos(math.radians(alat)), (max(lats) - min(lats)) * 111320.0)
            north_spans.append(span_m)
            north_chevs.append(alat)
    assert len(north_chevs) >= 3, f"KEWR 22R north blastpad missing full 6-vertex chevrons: {len(north_chevs)}"
    assert north_partial >= 2, f"KEWR 22R north blastpad missing partial corner legs / demarcation bar: {north_partial}"
    assert max(north_spans) >= 34.0, f"KEWR 22R chevrons do not reach near stopway edges: max span={max(north_spans):.1f}m"

    # KIAD: zero Gateway '1C-CAT_' / '1C-APCH' SPHPS leakage + ground-painted SPHPS present
    iad_sp = query_pmtiles_features(pmtiles, "special", "icao='KIAD'")
    iad_sphps = [f["properties"]["label"] for f in iad_sp if f["properties"]["kind"] == "sphps_bg"]
    assert iad_sphps, "KIAD missing ground-painted sphps_bg"
    assert any(f["properties"]["kind"] == "sphps_glyph" for f in iad_sp), "KIAD missing ground-painted sphps_glyph"
    assert not any("CAT" in n or "APCH" in n for n in iad_sphps), f"KIAD leaked Gateway CAT/APCH sign: {iad_sphps}"

    # Military & Government coverage: KADW & KWAL
    for mil in ("KADW", "KWAL"):
        mp = query_pmtiles_features(pmtiles, "pavement", f"icao='{mil}'")
        assert any(f["properties"]["kind"] == "taxiway" for f in mp), f"{mil} missing taxiway pavement"
        assert any(f["properties"]["kind"] == "runway_fallback" for f in mp), f"{mil} missing NASR runway_fallback"
        mml = query_pmtiles_features(pmtiles, "markings_line", f"icao='{mil}'")
        assert any(f["properties"]["kind"] == "taxiway_centerline_primary" for f in mml), f"{mil} missing taxiway_centerline_primary"
        assert any(f["properties"]["kind"] == "hold_short_solid" for f in mml), f"{mil} missing hold_short_solid"
        msp = query_pmtiles_features(pmtiles, "special", f"icao='{mil}'")
        assert any(f["properties"]["kind"] == "sphps_bg" for f in msp), f"{mil} missing ground-painted sphps_bg"

    # Check 47N & KDOV
    n47_lines = query_pmtiles_features(pmtiles, "markings_line", "icao='47N'")
    assert any(f["properties"]["kind"] == "taxiway_centerline_primary" for f in n47_lines), "47N missing taxiway_centerline_primary"
    n47_holds = [h for h in svs["airports"]["47N"]["hold_shorts"] if not h["on_runway"]]
    assert n47_holds, "47N missing hold-shorts"
    for h in n47_holds:
        hl_m = math.hypot((h["lon1"] - h["lon0"]) * 111320.0 * math.cos(math.radians(h["lat0"])), (h["lat1"] - h["lat0"]) * 111320.0)
        assert hl_m <= 14.0, f"47N narrow taxiway hold-short bar overhung pavement edge: {hl_m:.1f}m"
    n47_sp = query_pmtiles_features(pmtiles, "special", "icao='47N'")
    assert any(f["properties"]["kind"] == "sphps_bg" for f in n47_sp) and any(f["properties"]["kind"] == "sphps_glyph" for f in n47_sp), "47N missing ground-painted SPHPS"
    n47_pave = query_pmtiles_features(pmtiles, "pavement", "icao='47N'")
    assert any(f["properties"]["kind"] == "taxiway" for f in n47_pave), "47N missing taxiway pavement"
    kdov_ml = query_pmtiles_features(pmtiles, "markings_line", "icao='KDOV'")
    assert any(f["properties"]["kind"] == "hold_short_solid" for f in kdov_ml), "KDOV missing Pattern A hold-short"

    # Check KJFK
    jfk_labels = query_pmtiles_features(pmtiles, "labels", "icao='KJFK'")
    assert jfk_labels, "KJFK missing labels"
    jfk_twy = {f["properties"]["name"] for f in jfk_labels if f["properties"]["kind"] == "taxiway"}
    assert "G" in jfk_twy and "B" in jfk_twy, f"KJFK missing FAA G/B labels: {sorted(jfk_twy)[:15]}"
    jfk_sp = query_pmtiles_features(pmtiles, "special", "icao='KJFK'")
    assert any(f["properties"]["kind"] == "ils_hold_yellow_poly" for f in jfk_sp), "KJFK missing AIM FIG 2-3-16 ILS hold ladder"
    assert sum(1 for f in jfk_sp if f["properties"]["kind"] == "taxiway_shoulder_stripe") >= 10, "KJFK missing AIM FIG 2-3-10 taxiway shoulder stripes"
    jfk_holds_13r = [h for h in svs["airports"]["KJFK"]["hold_shorts"] if not h["on_runway"] and "13R" in h["rwy"]]
    assert jfk_holds_13r, "KJFK missing 13R-31L hold-shorts"
    # Verify ADG VI >= 82 m (280 ft = 85.34 m) setback from 13R-31L centerline
    lat13r, lon13r = 40.64836133, -73.81671472
    lat31l, lon31l = 40.62799441, -73.77178075
    cos_j = math.cos(math.radians(40.64))
    p0x, p0y = lon13r * 111320.0 * cos_j, lat13r * 111320.0
    p1x, p1y = lon31l * 111320.0 * cos_j, lat31l * 111320.0
    rl = math.hypot(p1x - p0x, p1y - p0y)
    rux, ruy = (p1x - p0x) / rl, (p1y - p0y) / rl
    md_zone_holds = []
    for h in jfk_holds_13r:
        mx = 0.5 * (h["lon0"] + h["lon1"]) * 111320.0 * cos_j
        my = 0.5 * (h["lat0"] + h["lat1"]) * 111320.0
        perp = abs((mx - p0x) * (-ruy) + (my - p0y) * rux)
        assert perp >= 82.0, f"KJFK 13R-31L hold-short setback too close ({perp:.1f}m < 82m ADG VI 280ft): {h}"
        if 40.6408 <= 0.5 * (h["lat0"] + h["lat1"]) <= 40.6442 and -73.8035 <= 0.5 * (h["lon0"] + h["lon1"]) <= -73.7995:
            md_zone_holds.append(h)
    assert len(md_zone_holds) >= 2, f"KJFK 13R-31L MD junction missing dual hold-shorts: {len(md_zone_holds)}"

    # Verify KJFK RWY 13L/31R x Taxiway Y: no through-crossing Y centerline inside 13L/31R,
    # while curved lead-on/lead-off centerlines & dual Y hold-shorts are preserved
    jfk_ml = query_pmtiles_features(pmtiles, "markings_line", "icao='KJFK'")
    cos_31r = math.cos(math.radians(40.65))
    r13l_p0 = (-73.79023905 * 111320.0 * cos_31r, 40.65776444 * 111320.0)
    r31r_p1 = (-73.75927272 * 111320.0 * cos_31r, 40.64372458 * 111320.0)
    r31r_len = math.hypot(r31r_p1[0] - r13l_p0[0], r31r_p1[1] - r13l_p0[1])
    u31x, u31y = (r31r_p1[0] - r13l_p0[0]) / r31r_len, (r31r_p1[1] - r13l_p0[1]) / r31r_len
    y_inside_31r = 0
    lead_inside_31r = 0
    for f in jfk_ml:
        pr = f["properties"]
        if not pr["kind"].startswith("taxiway_centerline"):
            continue
        coords = f["geometry"]["coordinates"]
        lines = [coords] if f["geometry"]["type"] == "LineString" else coords
        for line in lines:
            for k in range(len(line) - 1):
                lon0, lat0 = merc_to_ll(line[k])
                lon1, lat1 = merc_to_ll(line[k + 1])
                mx = 0.5 * (lon0 + lon1) * 111320.0 * cos_31r - r13l_p0[0]
                my = 0.5 * (lat0 + lat1) * 111320.0 - r13l_p0[1]
                s = mx * u31x + my * u31y
                t = -mx * u31y + my * u31x
                if 2550.0 <= s <= 2960.0 and abs(t) < 18.0:
                    if pr.get("freq") == "Y":
                        y_inside_31r += 1
                    else:
                        lead_inside_31r += 1
    assert y_inside_31r == 0, f"KJFK Y straight runway-crossing centerline leaked inside RWY 13L/31R ({y_inside_31r} segs)"
    assert lead_inside_31r >= 1, f"KJFK curved lead-on/off lines inside 31R missing ({lead_inside_31r})"
    jfk_holds_31r_y = [
        h for h in svs["airports"]["KJFK"]["hold_shorts"]
        if not h["on_runway"] and ("13L" in h["rwy"] or "31R" in h["rwy"])
        and 40.6438 <= 0.5 * (h["lat0"] + h["lat1"]) <= 40.6472
        and -73.7660 <= 0.5 * (h["lon0"] + h["lon1"]) <= -73.7600
    ]
    assert len(jfk_holds_31r_y) >= 2, f"KJFK RWY 13L/31R x Y missing dual hold-shorts: {len(jfk_holds_31r_y)}"

    # Check KWRI if included in build
    if "KWRI" in svs["airports"]:
        wri_labels = query_pmtiles_features(pmtiles, "labels", "icao='KWRI'")
        wri_twy = [f["properties"]["name"] for f in wri_labels if f["properties"]["kind"] == "taxiway"]
        assert "K" in wri_twy and "D" in wri_twy, f"KWRI missing K/D labels: {sorted(set(wri_twy))}"
        assert wri_twy.count("L") >= 3 and wri_twy.count("H") >= 3, f"KWRI L/H labels not repeated: L={wri_twy.count('L')}, H={wri_twy.count('H')}"
        wri_d_holds = [
            h for h in svs["airports"]["KWRI"]["hold_shorts"]
            if not h["on_runway"] and "6-24" in h["rwy"] and 40.021 <= 0.5 * (h["lat0"] + h["lat1"]) <= 40.027 and -74.578 <= 0.5 * (h["lon0"] + h["lon1"]) <= -74.568
        ]
        assert wri_d_holds, "KWRI taxiway D missing hold-short at RWY 06/24"

    print(
        f"OK: airport_surface verified (zero Gateway) — KEWR stands={len(kewr_stands)}, "
        f"chevs={len(chevs)}, twy_holds={len(kewr_twy_rwy)}, rwy_rwy_holds={len(kewr_rwy_rwy)}, "
        f"hs1_holds={len(hs1_holds)}, KJFK_13R_holds={len(jfk_holds_13r)}, md_holds={len(md_zone_holds)}, KDOV_lines={len(kdov_ml)}"
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
