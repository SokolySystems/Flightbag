#!/usr/bin/env python3
"""Probes live FAA Orders & Notices + Air Traffic Publications for JO 7360.1 updates.

Exit codes:
  0  = up to date with data/jo7360_sources.toml
  10 = new baseline Order JO 7360.1x detected (or baseline PDF URL/SHA-256 changed)
  11 = new supplemental Notice JO 7360.x detected
  2  = network / parse / cross-check error
"""

from __future__ import annotations

import argparse
import hashlib
import json
import re
import sys
import tomllib
import urllib.request
from pathlib import Path

ORDERS_LIST_URL = (
    "https://www.faa.gov/regulations_policies/orders_notices/"
    "index.cfm/go/document.list?omni=OrdersNotices&q=7360&status=current"
)
DOC_INFO_URL = (
    "https://www.faa.gov/regulations_policies/orders_notices/"
    "index.cfm/go/document.information/documentID/{doc_id}"
)
AT_PUBS_URL = "https://www.faa.gov/air_traffic/publications/"


def fetch_text(url: str) -> str:
    req = urllib.request.Request(url, headers={"User-Agent": "Mozilla/5.0 SokolyFlightbag/1.0"})
    with urllib.request.urlopen(req, timeout=30) as resp:
        return resp.read().decode("utf-8", errors="replace")


def fetch_sha256(url: str) -> str:
    req = urllib.request.Request(url, headers={"User-Agent": "Mozilla/5.0 SokolyFlightbag/1.0"})
    h = hashlib.sha256()
    with urllib.request.urlopen(req, timeout=60) as resp:
        while chunk := resp.read(65536):
            h.update(chunk)
    return h.hexdigest()


def parse_document_list(html: str) -> list[dict]:
    items = []
    for m in re.finditer(
        r"/regulations_policies/orders_notices/index\.cfm/go/document\.information/documentID/(\d+)",
        html,
    ):
        doc_id = int(m.group(1))
        window = html[max(0, m.start() - 250) : min(len(html), m.end() + 400)]
        num_m = re.search(r"\bJO\s*7360\.\d+[A-Z]*\b", window)
        if not num_m:
            continue
        number = re.sub(r"\s+", " ", num_m.group(0).strip())
        if any(it["document_id"] == doc_id for it in items):
            continue
        items.append({"number": number, "document_id": doc_id})
    return items


def inspect_doc_info(doc_id: int) -> dict:
    html = fetch_text(DOC_INFO_URL.format(doc_id=doc_id))
    pdf_m = re.search(r'href="(https://www\.faa\.gov/documentLibrary/media/[^"]+\.pdf)"', html)
    if not pdf_m:
        pdf_m = re.search(r'href="(/documentLibrary/media/[^"]+\.pdf)"', html)
    pdf_url = None
    if pdf_m:
        raw = pdf_m.group(1)
        pdf_url = raw if raw.startswith("http") else f"https://www.faa.gov{raw}"
    date_m = re.search(r"Effective Date.*?<dd>\s*(\d{4}-\d{2}-\d{2}|\d{2}/\d{2}/\d{4})\s*</dd>", html, re.S)
    eff = date_m.group(1) if date_m else ""
    if re.fullmatch(r"\d{2}/\d{2}/\d{4}", eff):
        mm, dd, yyyy = eff.split("/")
        eff = f"{yyyy}-{mm}-{dd}"
    return {"pdf_url": pdf_url, "effective_date": eff}


def parse_at_pubs_order(html: str) -> dict | None:
    m = re.search(
        r'href="(https://www\.faa\.gov/documentLibrary/media/Order/[^"]*7360\.1[^"]*\.pdf)"[^>]*>\s*(JO\s*7360\.1[A-Z]+)\s*</a>',
        html,
    )
    if not m:
        return None
    window = html[m.end() : m.end() + 300]
    date_m = re.search(r"\((\d{2}/\d{2}/\d{4})\)", window)
    eff = ""
    if date_m:
        mm, dd, yyyy = date_m.group(1).split("/")
        eff = f"{yyyy}-{mm}-{dd}"
    return {
        "edition": re.sub(r"\s+", " ", m.group(2).strip()),
        "pdf_url": m.group(1),
        "effective_date": eff,
    }


def main() -> int:
    parser = argparse.ArgumentParser(description="Check FAA JO 7360.1 baseline & Notice updates.")
    parser.add_argument("--sources", type=Path, default=Path("data/jo7360_sources.toml"))
    parser.add_argument("--write-updated-order", action="store_true")
    args = parser.parse_args()

    with args.sources.open("rb") as f:
        pinned = tomllib.load(f)

    try:
        list_html = fetch_text(ORDERS_LIST_URL)
        at_html = fetch_text(AT_PUBS_URL)
    except Exception as exc:
        print(json.dumps({"error": f"fetch failed: {exc}"}))
        return 2

    items = parse_document_list(list_html)
    orders = [it for it in items if re.fullmatch(r"JO 7360\.1[A-Z]+", it["number"])]
    notices = [it for it in items if re.fullmatch(r"JO 7360\.\d+", it["number"]) and not it["number"].startswith("JO 7360.1")]

    at_order = parse_at_pubs_order(at_html)
    if not orders or not at_order:
        print(json.dumps({"error": "failed to locate JO 7360.1 baseline on FAA pages", "orders": orders, "at_order": at_order}))
        return 2

    live_order = dict(orders[0])
    live_order.update(inspect_doc_info(live_order["document_id"]))
    if live_order.get("pdf_url") != at_order["pdf_url"]:
        print(json.dumps({"error": "FAA Orders&Notices and AT_Pubs disagree on PDF URL", "orders_notices": live_order, "at_pubs": at_order}))
        return 2

    pinned_order = pinned["order"]
    pinned_notices = {n["document_id"]: n for n in pinned.get("notices", [])}
    new_notices = []
    for n in notices:
        if n["document_id"] not in pinned_notices:
            info = inspect_doc_info(n["document_id"])
            new_notices.append({**n, **info})

    order_changed = (
        live_order["number"] != pinned_order["edition"]
        or live_order["document_id"] != pinned_order["document_id"]
        or live_order["pdf_url"] != pinned_order["pdf_url"]
    )
    if order_changed:
        live_sha = fetch_sha256(live_order["pdf_url"])
        eff = live_order.get("effective_date") or at_order["effective_date"]
        if args.write_updated_order:
            new_toml = (
                "# Pinned FAA Order JO 7360.1 baseline and active supplemental Notices (Public Domain).\n"
                "# Checked weekly by `.github/workflows/jo7360-aircraft.yml` via `scripts/check-jo7360-updates.py`.\n\n"
                "[order]\n"
                f'edition = "{live_order["number"]}"\n'
                f'document_id = {live_order["document_id"]}\n'
                f'effective_date = "{eff}"\n'
                f'pdf_url = "{live_order["pdf_url"]}"\n'
                f'sha256 = "{live_sha}"\n'
            )
            args.sources.write_text(new_toml)
        print(json.dumps({"status": "new_order", "order": {**live_order, "effective_date": eff, "sha256": live_sha}, "new_notices": new_notices}, indent=2))
        return 10

    if new_notices:
        print(json.dumps({"status": "new_notice", "new_notices": new_notices}, indent=2))
        return 11

    print(json.dumps({"status": "up_to_date", "edition": pinned_order["edition"], "notices": [n["number"] for n in pinned.get("notices", [])]}, indent=2))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
